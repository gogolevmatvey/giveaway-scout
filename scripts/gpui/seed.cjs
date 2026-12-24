// Called once by the GPUI staging script. Isolated synthetic profiles for both binaries.
const {DatabaseSync} = require('node:sqlite');
const {join, resolve, dirname, basename} = require('node:path');
const {execFileSync} = require('node:child_process');
const {mkdirSync, copyFileSync, readFileSync} = require('node:fs');

const stage = resolve(process.argv[2] || '.');
if (!/^[0-9a-f]{32}$/.test(basename(dirname(stage))) ||
    basename(stage) !== 'bundle' || dirname(dirname(stage)) !== resolve(__dirname, '../../artifacts/windows-vm')) {
    throw Error('Expected the new paired UI staging directory');
}
const cli = resolve(process.argv[3]);
if (basename(cli)!=='giveaway-scout-cli.exe') throw Error('Expected the CLI schema initializer');
// Never run a legacy executable against the guest's default profile.
for(const [file,testing] of [['giveaway-scout.exe',true],['giveaway-scout-release.exe',false]]) {
    const bytes=readFileSync(join(stage,file));
    if(!bytes.includes(Buffer.from('giveaway-scout-gpui')) || !bytes.includes(Buffer.from('--data-dir'))){
        throw Error('Expected the native GPUI binary with an isolated profile option: '+file);
    }
    // Regular debug builds also mention --first-launch when rejecting test
    // arguments. Only the demo parser reads --lang to select a fixture.
    const fixtures=bytes.includes(Buffer.from('--first-launch')) && bytes.includes(Buffer.from('--lang'));
    if (testing !== fixtures) {
        throw Error(testing ? 'Rebuild giveaway-scout-gpui with --features ui-tests' :
            'Build the release executable without ui-tests before measuring it');
    }
}
const data = stage + '-host-build';
mkdirSync(data);
execFileSync(cli, ['--data-dir', data, 'config', 'set', 'initialSyncMode', 'silent'],
    {windowsHide: true, timeout: 30000});
const path = join(data, 'giveaway-scout.db');
for (const lang of ['en','ru']) for(const mode of ['main','initial','check']){
const file=join(stage,lang+'-'+mode+'.db');
copyFileSync(path,file);
const db = new DatabaseSync(file);
try {
    if (db.prepare('SELECT count(*) n FROM notification_history').get().n) throw Error('Expected empty profile');
    db.exec(`
        BEGIN;
        INSERT OR REPLACE INTO usage_statistics_state(id,installation_id,last_attempt_at,last_success_day)
        VALUES(1,'00000000-0000-4000-8000-000000000001',unixepoch(),date('now'));
        UPDATE settings SET language_code='${lang}', initial_sync_mode='silent',
            automatic_update_checks=0, keep_running_in_tray=0, start_at_login=0, start_in_tray=0,
            givee_club_enabled=0, games_for_farm_enabled=0, zeros_enabled=0, free_steam_keys_enabled=0,
            gamer_power_enabled=0, epic_games_store_enabled=0, steam_db_enabled=0, fanatical_enabled=0,
            steam_country='RU', epic_games_country='RU', date_format='${lang==='en'?'mdy':'dmy'}', time_format='${lang==='en'?'h12':'h24'}', http_timeout_seconds=10, http_retry_count=0;
        WITH RECURSIVE seq(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM seq WHERE n<11)
        INSERT INTO notification_history(id,tracking_key,source,kind,title,url,received_at_utc,store,discovery_batch,source_position)
        SELECT printf('card-%05d',n),printf('GiveeClub:%d',n),'giveeClub','giveaway',
            CASE n WHEN 0 THEN 'Vampire Party' WHEN 1 THEN 'Breathedge' WHEN 2 THEN 'Horror In Santa Land' WHEN 3 THEN 'The Dark Meadow' WHEN 4 THEN 'Earth Simulator' WHEN 5 THEN 'Super Clown Spookyland' WHEN 6 THEN 'Catch the Turtle' WHEN 7 THEN 'PINK ELEPHANT' WHEN 8 THEN 'PlateUp!' WHEN 9 THEN 'Random Game' WHEN 10 THEN '1000xRESIST' ELSE 'Circle Empires' END,'https://example.com/game',strftime('%Y-%m-%dT%H:%M:%SZ','2026-12-20 09:00:00',printf('-%d hours',4*n)),'steam',1,n FROM seq;
        INSERT INTO campaigns(id,anchor_history_id,title,url,kind,store,origin_source)
        SELECT 'campaign-'||id,id,title,url,kind,store,source FROM notification_history;
        INSERT INTO notification_campaigns(notification_id,campaign_id)
        SELECT id,'campaign-'||id FROM notification_history;
        INSERT INTO campaign_members(tracking_key,campaign_id,source,source_id,url,title,kind,store)
        SELECT tracking_key,'campaign-'||id,source,id,url,title,kind,store FROM notification_history;
        UPDATE notification_history SET read_at_utc='2026-12-20T10:00:00Z' WHERE source_position>=3;
        ${mode==='main'?'':'DELETE FROM notification_campaigns; DELETE FROM campaign_members; DELETE FROM campaigns; DELETE FROM notification_history;'}
        ${mode==='initial'?"DELETE FROM app_metadata WHERE key IN ('tracking_initialized','force_silent_baseline'); INSERT OR REPLACE INTO app_metadata(key,value) VALUES ('startup_setup_pending','true'); UPDATE settings SET initial_sync_mode=NULL, epic_games_store_enabled=1;":''}
        ${mode==='check'?'UPDATE settings SET givee_club_enabled=1;':''}
        COMMIT;
        PRAGMA wal_checkpoint(TRUNCATE);
    `);
    if (db.prepare('PRAGMA quick_check').get().quick_check !== 'ok' ||
        db.prepare('SELECT count(*) n FROM notification_history WHERE read_at_utc IS NULL').get().n !== (mode==="main"?3:0))
        throw Error('Fixture integrity check failed');
} finally { db.close(); }
}
