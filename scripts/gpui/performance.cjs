'use strict';

const {readFileSync, writeFileSync} = require('node:fs');
const {resolve} = require('node:path');
const [input, output] = process.argv.slice(2);
if (!input || !output || !/\.html$/i.test(output) || resolve(input) === resolve(output)) {
    throw Error('Usage: node scripts/gpui/performance.cjs performance.json output.html');
}
const report = JSON.parse(readFileSync(input, 'utf8').replace(/^\uFEFF/, ''));
const runs = report.runs;
if (report.schema !== 1 || report.complete !== true || !Array.isArray(runs) || runs.length !== 3 ||
    ![report.releaseSha256, report.fixtureSha256].every(hash => /^[a-f0-9]{64}$/i.test(hash)) ||
    !/^[a-f0-9]{32}$/.test(report.runId) || !Number.isFinite(Date.parse(report.startedUtc))) {
    throw Error('Expected three completed, traceable measurements');
}
const fields = [
    ['visibleMs', 'До появления окна', 1, 'мс'],
    ['settingsMs', 'Открытие настроек', 1, 'мс'],
    ['workingSetBytes', 'Рабочий набор', 1048576, 'МиБ'],
    ['privateBytes', 'Частная память', 1048576, 'МиБ'],
];
for (const [i, run] of runs.entries()) {
    if (run.index !== i + 1 || run.idleTree?.webview2Count !== 0 ||
        !Number.isSafeInteger(run.idleTree.processCount) || run.idleTree.processCount < 1 ||
        fields.some(([key]) => !Number.isFinite(run[key]) || run[key] <= 0)) {
        throw Error('Invalid sample ' + (i + 1));
    }
}
const fmt = new Intl.NumberFormat('ru-RU', {minimumFractionDigits: 1, maximumFractionDigits: 1});
const format = (v, scale, unit) => fmt.format(v / scale) + ' ' + unit;
const rows = fields.map(([key, title, scale, unit]) => {
    const values = runs.map(run => run[key]);
    const median = [...values].sort((a, b) => a - b)[1];
    return `<tr><th scope="row">${title}</th>
      ${values.map(v => '<td>' + format(v, scale, unit) + '</td>').join('')}
      <td><strong>${format(median, scale, unit)}</strong></td></tr>`;
}).join('\n');
const date = new Date(report.startedUtc).toISOString().replace('T', ' ').slice(0, 19);
const html = `<!doctype html>
<html lang="ru"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Giveaway Scout · Измерения GPUI</title>
<style>
:root{color-scheme:dark;font:16px/1.6 "Segoe UI",sans-serif;color:#eef3ff;background:#141926}
body{max-width:970px;margin:6vh auto;padding:0 20px 50px}
header{color:#69dcc0;font-weight:600;letter-spacing:.04em}
h1{font-size:clamp(28px,5vw,43px);letter-spacing:-.03em;line-height:1.15;margin:15px 0}
h2{font-size:21px;margin:34px 0 8px}p,li,small{color:#b9c6e0}
section{overflow-x:auto;border:1px solid #35415a;border-radius:13px;margin:30px 0 12px}
table{width:100%;border-collapse:collapse;white-space:nowrap;background:#1f2535;font-variant-numeric:tabular-nums}
th,td{text-align:right;padding:14px 18px;border-bottom:1px solid #323d53}
th:first-child{text-align:left}tbody th{font-weight:500}thead{color:#b8caff;background:#252e42}
td:last-child{background:#22384a;color:#83efd5}tbody tr:last-child>*{border:0}
code{overflow-wrap:anywhere;font-size:13px;color:#d0dfff}footer{margin-top:30px;padding-top:18px;border-top:1px solid #35415a}
</style>
<header>Giveaway Scout · GPUI · Release</header>
<h1>Скорость работы и память</h1>
<p>Windows x64 в Hyper-V · 1100 × 740 · ${date} UTC</p>
<section><table>
<thead><tr><th>Показатель</th><th>Запуск 1</th><th>Запуск 2</th><th>Запуск 3</th><th>Медиана</th></tr></thead>
<tbody>${rows}</tbody></table></section>
<p>Во всех трёх снимках дерева процессов на простое WebView2 отсутствовал. Число процессов с учётом Scout по запускам — ${runs.map(run => run.idleTree.processCount).join(', ')}.</p>
<h2>Как проводили измерения</h2>
<p>Каждый запуск использовал отдельную копию английского профиля с 12 тестовыми карточками. Все источники, проверка обновлений и автозапуск отключены. Системный кэш между запусками не очищали.</p>
<ul>
<li>Время запуска отсчитывали до обнаружения видимого окна. Опрос каждые 35 мс не определяет момент готовности всех элементов.</li>
<li>Для настроек измеряли время от нажатия кнопки мыши до появления выделения вкладки Sources. Между проверками экрана выдерживали 5 мс.</li>
<li>Память основного процесса снимали через 3 с после установки размера окна. Рабочий набор включает резидентные страницы. Частная память показывает объём выделенной частной виртуальной памяти. Эти показатели пересекаются, складывать их нельзя.</li>
</ul>
<p>Результаты описывают эту виртуальную машину в режиме простоя. Нагрузка при проверке сайтов отдельно здесь не измерялась.</p>
<footer><small>Идентификатор прогона</small><br><code>${report.runId}</code><br>
<small>SHA-256 программы</small><br><code>${report.releaseSha256}</code><br>
<small>SHA-256 тестовой базы</small><br><code>${report.fixtureSha256}</code></footer>
</html>`;
writeFileSync(output, html, {encoding: 'utf8', flag: 'wx'});
