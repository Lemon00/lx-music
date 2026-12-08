"""Extract names/memberships only; never execute reference scripts or import old URLs."""
import argparse
import json
from pathlib import Path


def read_list(path, encoding):
    root, group = '', ''
    for line in path.read_text(encoding, errors='replace' if encoding == 'utf-8' else 'strict').splitlines():
        parts = line.strip().split('/', 3)
        if len(parts) != 4:
            continue
        kind, _, sid, name = parts
        if not line.startswith('\t'):
            root, group = name, ''
        elif kind == '1':
            group = name
        elif kind == '0' and int(sid) > 0:
            yield int(sid), name, root, group


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('reference', type=Path)
    parser.add_argument('--source', type=Path, default=Path('docs/stations_full.json'))
    parser.add_argument('--output', type=Path, default=Path('docs/radio-source-labels.json'))
    args = parser.parse_args()
    source = json.loads(args.source.read_text('utf-8'))
    wanted = {row['id'] for row in source}
    roots = {'11': 'Recommended', '12': 'Genres', '13': 'Foreign', '14': 'Comprehensive', '15': 'Domestic'}
    labels = {}
    for number, category in roots.items():
        for position, (sid, name, _, group) in enumerate(read_list(args.reference / 'Data/chs' / (number + '.txt'), 'gb18030')):
            if sid not in wanted:
                continue
            label = labels.setdefault(str(sid), {'name': name, 'entries': []})
            entry = {'category': category, 'group': group, 'position': position}
            if not any(e['category'] == category and e['group'] == group for e in label['entries']):
                label['entries'].append(entry)
    for number in roots:
        for position, (sid, name, root, group) in enumerate(read_list(args.reference / 'Data/eng' / (number + '.txt'), 'utf-8')):
            if sid in wanted:
                label = labels.setdefault(str(sid), {'name': '', 'entries': []})
                if not label['name'] and '\ufffd' not in name:
                    label['name'] = name
                label.setdefault('paths', []).append([root, group, position])
    args.output.write_text(json.dumps(labels, ensure_ascii=False, indent=2) + '\n', 'utf-8')
    print(f'{len(labels)} source IDs with names/memberships -> {args.output}')


if __name__ == '__main__':
    main()
