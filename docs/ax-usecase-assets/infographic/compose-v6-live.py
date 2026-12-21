# SPDX-License-Identifier: GPL-3.0-or-later
from pathlib import Path
import base64
import html
import json
import sys
import xml.etree.ElementTree as ET

sys.path.insert(0, '/tmp/flowmux-media-deps')
import cairosvg
from PIL import Image

root = Path(__file__).resolve().parents[3]
assets = root / 'docs/ax-usecase-assets'
refs = assets / 'infographic/references'
out = assets / 'infographic'
live = out / 'live-v0141'
parts = []
used = []
BG, CARD, BORDER = '#080d13', '#121b25', '#2b3a49'
WHITE, MUTED, CYAN = '#f2f5f8', '#a9b9c8', '#22d3ee'

def rect(x, y, w, h, fill, radius=0, stroke=None):
    parts.append(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{radius}" fill="{fill}"' + (f' stroke="{stroke}" stroke-width="2"' if stroke else '') + '/>')

def text(x, y, value, size=32, color=WHITE, weight=400):
    parts.append(f'<text x="{x}" y="{y}" font-family="Noto Sans CJK KR, sans-serif" font-size="{size}" font-weight="{weight}" fill="{color}">{html.escape(value)}</text>')

def picture(path, x, y, w, h, crop=None):
    assert path.is_file(), path
    mime = 'image/svg+xml' if path.suffix == '.svg' else 'image/png'
    uri = f'data:{mime};base64,' + base64.b64encode(path.read_bytes()).decode()
    if crop:
        iw, ih = Image.open(path).size
        cx, cy, cw, ch = crop
        assert 0 <= cx < cx + cw <= iw and 0 <= cy < cy + ch <= ih
        scale = min(w / cw, h / ch)
        x, y = x + (w - cw * scale) / 2, y + (h - ch * scale) / 2
        w, h = cw * scale, ch * scale
        parts.append(f'<svg x="{x}" y="{y}" width="{w}" height="{h}" viewBox="{cx} {cy} {cw} {ch}" preserveAspectRatio="xMidYMid meet" overflow="hidden"><image width="{iw}" height="{ih}" href="{uri}"/></svg>')
    else:
        parts.append(f'<image x="{x}" y="{y}" width="{w}" height="{h}" preserveAspectRatio="xMidYMid meet" href="{uri}"/>')
    used.append({'file': str(path.relative_to(root)), 'crop_xywh': crop})

parts.append('<svg xmlns="http://www.w3.org/2000/svg" width="2400" height="3240" viewBox="0 0 2400 3240" role="img" aria-labelledby="title desc">')
parts.append('<title id="title">Flowmux — AI 에이전트와 일하는 개발자를 위한 터미널</title><desc id="desc">공식 아이콘과 실제 시연 화면. Flowmux v0.14.1에서 Claude Code, Codex, 개발 서버, 테스트, 브라우저를 함께 실행한 새 메인 화면과 워크스페이스, CLI, 코드 리뷰, Session Flow, Agent Sessions, 팀 작업, 에디터, 알림, 문서 뷰어의 아홉 가지 활용 사례.</desc>')
rect(0, 0, 2400, 3240, BG)
rect(0, 0, 2400, 8, CYAN)
picture(refs/'flowmux.svg', 76, 58, 132, 132)
text(240, 157, 'Flowmux', 105, WHITE, 700)
rect(735, 76, 2, 108, BORDER)
text(786, 119, 'AI 에이전트와 일하는 개발자를 위한 터미널', 46, WHITE, 700)
text(789, 174, 'Agent Workflow Multiplexer Terminal', 33, MUTED)

rect(64, 242, 2272, 1060, CARD, 26, BORDER)
picture(live/'flowmux-live-multi-agent-3840.png', 88, 266, 1600, 1000)
text(104, 1288, '실제 실행 화면 · 여러 워크스페이스의 에이전트를 한곳에서 확인', 25, MUTED)
rect(1720, 276, 2, 990, BORDER)
text(1760, 320, 'MULTI-AGENT WORKSPACE', 26, CYAN, 700)
text(1760, 396, '에이전트는 함께,', 49, WHITE, 700)
text(1760, 464, '작업은 한눈에.', 49, WHITE, 700)
text(1760, 523, 'AI 개발 작업을 하나의 흐름으로', 29, MUTED)
for x, value, label in [(1760, '7', 'AGENTS'), (1940, '6', 'WORKSPACES'), (2120, '5', 'MAIN PANES')]:
    rect(x, 561, 164, 134, '#0b1119', 14, BORDER)
    text(x+20, 625, value, 53, CYAN, 700)
    text(x+20, 666, label, 18, MUTED, 700)
text(1760, 755, '01  여러 에이전트를 동시에', 32, WHITE, 700)
text(1760, 804, '작업 중·입력 대기·완료 상태를', 28, MUTED)
text(1760, 846, '에이전트 바에서 바로 확인', 28, MUTED)
rect(1760, 885, 524, 2, BORDER)
text(1760, 944, '02  프로젝트별 작업 공간', 32, WHITE, 700)
text(1760, 993, '워크스페이스로 맥락을 나누고', 28, MUTED)
text(1760, 1035, 'pane과 탭으로 유연하게 배치', 28, MUTED)
rect(1760, 1074, 524, 2, BORDER)
text(1760, 1133, '03  실행부터 결과 확인까지', 32, WHITE, 700)
text(1760, 1182, '터미널·테스트·브라우저를', 28, MUTED)
text(1760, 1224, '오가며 개발 흐름을 이어가기', 28, MUTED)

text(72, 1381, '개발 효율성을 높이는 다양한 기능 지원', 43, WHITE, 700)
text(1715, 1381, '실제 화면으로 보는 주요 기능', 30, MUTED)
cards = [
    ('WORKSPACE', '여러 프로젝트를 빠르게 전환', '작업별 워크스페이스와 터미널 분할', live/'flowmux-live-overview-3840.png', [330,90,3180,1370], CYAN),
    ('AGENT CLI', '서버 실행부터 테스트까지', '에이전트가 명령을 보내고 출력을 확인', live/'flowmux-live-main-3840.png', [530,1230,1650,1120], '#64b9f5'),
    ('CODE REVIEW', '리뷰 의견을 에이전트에 전달', '변경 코드를 보고 줄별 피드백 전송', refs/'code-review.png', None, '#ef9b73'),
    ('SESSION FLOW', '갈라진 대화를 그래프로 탐색', '분기 관계를 보고 이전 세션으로 이동', refs/'42d0wK8LRLQ-24.png', [360,95,1536,680], '#bfa6ff'),
    ('AGENT SESSIONS', '이전 대화를 찾아 다시 시작', '프로젝트별 대화 검색과 세션 재개', refs/'i0eK5eLPhr0-020.png', [850,50,1060,630], '#75b7ff'),
    ('TEAM · AGENTOFFICE', '역할을 나누고 진행 상태 확인', '구현·조사·리뷰를 여러 에이전트에 배정', refs/'team-office.png', None, '#4bd5ae'),
    ('FILES · EDITOR', '파일을 열고 바로 편집', '파일 탐색과 코드 수정을 터미널 옆에서', assets/'images/03-files-editor.png', [233,35,965,710], '#6ed9c0'),
    ('NOTIFICATIONS', '입력이 필요한 순간을 확인', '에이전트 알림에서 해당 작업으로 이동', assets/'images/04-agent-notifications.png', [0,0,900,520], '#ffba6d'),
    ('DOCUMENT VIEWER', '에이전트가 만든 결과를 확인', 'Markdown·이미지 미리보기와 저장 반영', refs/'IWPEQMiBXTc-040.png', [590,160,1105,770], '#7cb4ff'),
]
assert len(cards) == 9
for i, (label, title, sub, path, crop, color) in enumerate(cards):
    x, y = 64 + (i % 3) * 768, 1420 + (i // 3) * 570
    rect(x, y, 736, 540, CARD, 20, BORDER)
    rect(x+24, y+26, 5, 62, color, 2)
    text(x+45, y+51, label, 27, color, 700)
    text(x+45, y+102, title, 35, WHITE, 700)
    text(x+28, y+149, sub, 28, MUTED)
    rect(x+20, y+177, 696, 341, '#0b1119', 10)
    picture(path, x+25, y+182, 686, 331, crop)

rect(64, 3144, 2272, 2, BORDER)
text(72, 3199, '메인·WORKSPACE·AGENT CLI: v0.14.1 직접 촬영 / 나머지: 기존 공개 시연 자료', 26, MUTED)
text(1770, 3199, 'flowmux.org', 32, WHITE, 700)
text(2056, 3199, 'v0.14.1 기능 기준', 25, MUTED)
parts.append('</svg>')
svg = out/'flowmux-intro-real-scenes-v6-live.svg'
svg.write_text('\n'.join(parts))
ET.parse(svg)
png = assets/'images/00-flowmux-real-scenes-v6-live-7200.png'
cairosvg.svg2png(url=str(svg), write_to=str(png), output_width=7200, output_height=9720)
assert Image.open(png).size == (7200, 9720)
preview = assets/'images/00-flowmux-real-scenes-v6-live-preview.png'
cairosvg.svg2png(url=str(svg), write_to=str(preview), output_width=1200, output_height=1620)
pdf = out/'Flowmux-infographic-v6-live.pdf'
cairosvg.svg2pdf(url=str(svg), write_to=str(pdf))
notes = {
    'status': 'Local draft only. No upload, submission, comment or Word document changes.',
    'method': 'Real X11 window captures embedded in SVG. No generated, painted or composited fake application UI.',
    'flowmux_version': '0.14.1',
    'capture_date': '2026-11-12',
    'native_screenshot_size': [3840, 2400],
    'agent_capture': json.loads((live/'multi-agent-capture.json').read_text()),
    'export_size': [7200, 9720],
    'live_scenes': ['main', 'WORKSPACE', 'AGENT CLI'],
    'legacy_scene_sources': 'real-scenes-v3-draft-sources.json',
    'limitations': [
        'The local Workboard uses explicitly labelled demonstration data.',
        'Claude Code and Codex are real sessions. Five additional workspaces run tool-free design conversations. Actual capture-time states are recorded in live-v0141/multi-agent-capture.json.',
        'Codex context lookup hit a read-only cache path; its requested six tests did run and pass. This limitation is retained in the actual screenshot.',
        'Seven lower feature cards retain older public demonstration footage.',
        'SVG/PDF text and shapes remain vector; screenshots retain their native raster detail.'
    ],
    'embedded_images': used,
}
(out/'real-scenes-v6-live-sources.json').write_text(json.dumps(notes, ensure_ascii=False, indent=2)+'\n')
for path in (svg, png, preview, pdf):
    print(path, path.stat().st_size)
