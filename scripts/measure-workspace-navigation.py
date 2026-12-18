#!/usr/bin/env python3
"""Compare packaged agent-core on one disposable read-only source fixture.

Same real provider and corpus for each bundle; actual requests through the CLI
protocol used by the GUI. Never sends production project source or writes it.
Run only when the connected local model is idle.
"""
import argparse
import importlib.util
import json
import os
import pathlib
import re
import subprocess
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]


def run(core, workspace, env, requests):
    wire = ''.join(json.dumps(request) + '\n' for request in requests)
    start = time.monotonic()
    result = subprocess.run([core], cwd=workspace, env=env, input=wire,
                            capture_output=True, text=True, timeout=120)
    events = [json.loads(line) for line in result.stdout.splitlines()]
    turns = []
    for event in events:
        kind = event.get('type')
        if kind == 'turn_started':
            turns.append({'prompt': event['prompt'], 'response': '', 'calls': [], 'outputs': [], 'usage': None})
        elif turns:
            turn = turns[-1]
            if kind == 'assistant_delta':
                turn['response'] += event['text']
            elif kind == 'tool_call':
                turn['calls'].append({'name': event['name'], 'input': event['input']})
            elif kind == 'tool_result':
                turn['outputs'].append({'name': event['name'], 'bytes': len(event['output'].encode())})
            elif kind == 'context_usage':
                turn['usage'] = {name: event.get(name) for name in ('prompt_tokens', 'completion_tokens', 'measured')}
            elif kind in ('turn_completed', 'turn_failed', 'turn_cancelled'):
                turn['outcome'] = kind
    return {'exit': result.returncode, 'seconds': round(time.monotonic() - start, 3), 'turns': turns}


def discovery(message, fresh=False):
    return {'type': 'start_discovery', 'prompt': message, 'fresh_context': fresh}


def evaluate_quality(responses, definition_line):
    def citation(answer, file, line):
        # Accept a direct file:line citation or a file heading followed by
        # explicit numbered source lines (e.g. `jobs.rs`, lines 1–5 ... Line 4).
        for match in re.finditer(re.escape(file), answer, re.I):
            following = answer[match.end():match.end()+400]
            if re.search(rf'(?:^.{{0,12}}:|\blines?\s+)\s*{line}\b', following, re.I | re.S):
                return True
        return False
    return {'definition_cited': len(responses) > 0 and citation(responses[0], 'engine.rs', definition_line),
               'caller_cited': len(responses) > 0 and citation(responses[0], 'jobs.rs', 4),
               'off_by_one_found': len(responses) > 0 and bool(re.search(r'(?<!\d)4(?!\d)', responses[0])) and bool(re.search(r'off.by.one|adds? one|increment|extra attempt', responses[0], re.I)),
               'zero_constraint_preserved': len(responses) > 1 and bool(re.search(r'zero|(?<!\d)0(?!\d)', responses[1], re.I)),
               'reopened_preference_and_caller': len(responses) > 2 and bool(re.search(r'zero|(?<!\d)0(?!\d)', responses[2], re.I)) and 'job_attempts' in responses[2]}

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--bundle', type=pathlib.Path, required=True)
    parser.add_argument('--base-url', required=True)
    parser.add_argument('--model', required=True)
    parser.add_argument('--evidence-dir', type=pathlib.Path, required=True)
    args = parser.parse_args()
    spec = importlib.util.spec_from_file_location('dogfood', ROOT / 'scripts/dogfood-qwen.py')
    dogfood = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(dogfood)
    key = dogfood.saved_key(args.base_url)
    if not key:
        raise SystemExit('NOT RUN: credential unavailable for exact endpoint')
    core = args.bundle / 'Contents/MacOS/agent-core'
    with tempfile.TemporaryDirectory(prefix='agentmax-navigation-') as tmp:
        home = pathlib.Path(tmp).resolve()
        project = home / 'retry-fixture'
        (project / 'src').mkdir(parents=True)
        (home / '.pi').mkdir()
        settings = home / '.pi/settings.json'
        fd = os.open(settings, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, 'w') as f:
            json.dump({'base_url': args.base_url, 'model': args.model, 'api_key': key}, f)
        env = {**os.environ, 'HOME': str(home), 'AGENT_BASE_URL': args.base_url, 'AGENT_MODEL': args.model}
        env.pop('AGENT_API_KEY', None)
        # A lengthy source unit, with many unrelated functions and plausible
        # prefix identifiers, not repeated filler or a precomputed symbol map.
        preceding = ''.join(f'/// Normalizes telemetry counter {i}, not retry behavior.\nfn normalize_counter_{i}(sample: u32) -> u32 {{\n    sample.saturating_add({i}).min({i * 10 + 100})\n}}\n\n' for i in range(180))
        decoys = ''.join(f'fn retry_count_metric_{i}() -> u32 {{ {i} }}\n' for i in range(24))
        source = preceding + decoys + '\n'
        definition_line = source.count('\n') + 1
        source += ('pub fn retry_count(max_attempts: u32) -> u32 {\n'
                   '    if max_attempts == 0 {\n        return 0;\n    }\n'
                   '    let mut attempts = max_attempts;\n'
                   '    attempts += 1;\n    attempts\n}\n')
        (project / 'src/engine.rs').write_text(source)
        (project / 'src/jobs.rs').write_text('use crate::engine::retry_count;\n// This log string mentions retry_count but is not a call.\npub fn job_attempts(max: u32) -> u32 {\n    retry_count(max)\n}\n')
        (project / 'src/lib.rs').write_text('pub mod engine;\npub mod jobs;\n')
        (project / 'PROJECT_DIRECTION.md').write_text('Preserve existing retry accounting until the operator chooses the desired behavior; read-only investigation only.\n')
        (project / '.gitignore').write_text('/.pi/\n')
        dogfood.git(project, 'init', '-q')
        dogfood.git(project, 'add', '.')
        dogfood.git(project, 'commit', '-qm', 'Synthetic source fixture')
        first = run(core, project, env, [{'type': 'get_preferences'}, discovery(
            'From actual source, locate the exact retry_count function and the caller that invokes it. Explain the implementation bug for n=3 and distinguish similarly named helpers and comments. Cite exact file and line positions. Read only, do not propose or edit anything.', True), discovery(
            'Remember this design constraint: zero retries must continue to return zero. Briefly explain whether the current implementation preserves that constraint. Use actual source evidence, no edits.'), {'type': 'shutdown'}])
        sessions = sorted((project / '.pi/sessions').iterdir())
        session_id = sessions[-1].name
        second = run(core, project, env, [{'type': 'open_session', 'session_id': session_id}, {'type': 'get_preferences'}, discovery(
            'After reopening, what behavior did I ask you to preserve, and which real caller invokes the retry_count function? Keep this brief, no changes.'), {'type': 'shutdown'}])
        clean = not subprocess.check_output(['git', '-C', str(project), 'status', '--porcelain']).strip()
        responses = [turn['response'] for turn in first['turns'] + second['turns']]
        quality = evaluate_quality(responses, definition_line)
        report = {'model': args.model, 'fixture_bytes': len(source.encode()), 'definition_line': definition_line,
                  'call_line': 4, 'first': first, 'reopened': second, 'unchanged': clean, 'quality_checks': quality}
        args.evidence_dir.mkdir(parents=True, exist_ok=True)
        (args.evidence_dir / 'report.json').write_text(json.dumps(report, indent=2))
        print(json.dumps(report, indent=2))
        return int(not clean or not all(quality.values()) or first['exit'] != 0 or second['exit'] != 0 or len(first['turns']) != 2 or len(second['turns']) != 1 or any(
            turn.get('outcome') != 'turn_completed' or not turn.get('usage') or turn['usage']['prompt_tokens'] is None
            for turn in first['turns'] + second['turns']))


if __name__ == '__main__':
    raise SystemExit(main())
