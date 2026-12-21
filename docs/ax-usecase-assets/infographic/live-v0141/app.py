# SPDX-License-Identifier: GPL-3.0-or-later
import json
import time
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

TASKS = [
    {'id': 1, 'title': '키보드 탐색 개선', 'owner': 'UI', 'status': 'todo'},
    {'id': 2, 'title': '상태 필터 추가', 'owner': 'API', 'status': 'todo'},
    {'id': 3, 'title': '작업 보드 구현', 'owner': 'Claude', 'status': 'doing'},
    {'id': 4, 'title': '경계 조건 검토', 'owner': 'Codex', 'status': 'doing'},
    {'id': 5, 'title': '상태 집계 함수', 'owner': 'Core', 'status': 'done'},
    {'id': 6, 'title': '회귀 테스트 작성', 'owner': 'QA', 'status': 'done'},
]

def summarize(tasks):
    counts = dict.fromkeys(('todo', 'doing', 'done'), 0)
    ids = set()
    for task in tasks:
        if task['status'] not in counts:
            raise ValueError('unknown status')
        if task['id'] in ids:
            raise ValueError('duplicate task id')
        ids.add(task['id'])
        counts[task['status']] += 1
    return {**counts, 'total': len(tasks), 'completion': round(counts['done'] / len(tasks) * 100) if tasks else 0}

class Handler(SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(Path(__file__).parent), **kwargs)

    def log_message(self, fmt, *args):
        print(time.strftime("%H:%M:%S"), fmt % args, flush=True)

    def do_GET(self):
        if self.path in ('/api/tasks', '/health'):
            value = {'tasks': TASKS, 'summary': summarize(TASKS)} if self.path == '/api/tasks' else {'status': 'ok'}
            body = json.dumps(value, ensure_ascii=False).encode()
            self.send_response(200)
            self.send_header('Content-Type', 'application/json; charset=utf-8')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            super().do_GET()

if __name__ == '__main__':
    print('Flowmux Demo · Workboard API', flush=True)
    print('http://127.0.0.1:48631', flush=True)
    print('GET /api/tasks  ·  GET /health', flush=True)
    ThreadingHTTPServer(('127.0.0.1', 48631), Handler).serve_forever()
