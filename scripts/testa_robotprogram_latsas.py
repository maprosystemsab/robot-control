#!/usr/bin/env python3
"""Helhetsprov av uppdateringen av ROBOTENS EGET PROGRAM (robotd) från klienten, utan
hårdvara och utan att röra den här datorns systemd, /usr/local/bin eller tjänster:

    cargo build -p robotd --features provnyckel
    python3 scripts/testa_robotprogram_latsas.py           # --behall sparar mappen
    cargo build -p robotd                                  # efteråt: inget provbygge kvar i target

Den riktiga robotd (provbygge, så att listorna kan signeras med provnyckeln) kör från en
egen mapp (BAS/bin/robotd) mot ett låtsas-Car_Client. Skriptet spelar systemd:
- "tjänsten": robotd startas om varje gång den slutar (Restart=always),
- "systemctl": ett litet skript som robotd anropar i stället för det riktiga. Det läser
  enheterna robotd själv har skrivit (under BAS/rot/etc/systemd/system) och startar klockan
  som kör den GAMLA programfilen med --aterstall-om-obekraftad när tiden gått ut.

Kontrollerar:
- en ny version som fungerar: hämtas, byts in, robotd startar om, och den nya versionen
  bekräftar sig själv UTAN att någon klient ansluter igen (robotd håller själv länken till
  Car_Client under väntan, så att styrkortets svar syns),
- en ny version som kraschar direkt, och en som hänger utan att krascha (den här tjänsten
  har ingen vakthund): roboten kör den förra versionen igen och säger det,
- det som aldrig byts in: en fil som uppger fel version, en ändrad fil,
- spärrarna (AKTIVERA, bara föraren) och att SentinAnt-robotarnas paket aldrig erbjuds.
"""
import functools, hashlib, http.server, json, os, re, shutil, signal, socket, subprocess, sys, tempfile, threading, time

HAR = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HAR)
from testa_firmware_latsas import Kort, ws_connect, ws_send, ws_recv, control  # noqa: E402

ROOT = os.path.dirname(HAR)
PAKET = 'robotd-lite'
PLATTFORM = 'linux-x86_64'
ENHET = 'robotd-prov.service'
TIDSGRANS, FRISK = 15, 3

SYSTEMCTL = r'''#!/usr/bin/env bash
# Låtsas-systemctl för helhetsprovet (testa_robotprogram_latsas.py). Läser enheterna som robotd skrivit och
# spelar det systemd gör med dem. Rör ingenting utanför provmappen.
B='BASEN'
echo "$*" >> "$B/systemctl.log"
gar() { [ -e "$B/timer.pid" ] && kill -0 "$(cat "$B/timer.pid")" 2>/dev/null; }
stoppa() { if [ -e "$B/timer.pid" ]; then pid=$(cat "$B/timer.pid"); rm -f "$B/timer.pid"; kill -- "-$pid" 2>/dev/null || kill "$pid" 2>/dev/null; fi; }
case "$1" in
  enable)   # enable NAMN.timer: bara påslagen, så att klockan startar efter en omstart av roboten
    namn="${2%.timer}"; enheter="$B/rot/etc/systemd/system"
    grep -q '^WantedBy=timers.target' "$enheter/$namn.timer" || { echo "klockan startar inte efter en omstart av roboten" >&2; exit 1; }
    [ -e "$B/fel_enable" ] && { echo "Failed to enable unit" >&2; exit 1; } ;;
  restart)
    case "$*" in
      *.timer)   # restart NAMN.timer: klockan dras upp på nytt, med tiden räknad från nu
        namn="${2%.timer}"; enheter="$B/rot/etc/systemd/system"
        sek=$(sed -n 's/^OnActiveSec=//p' "$enheter/$namn.timer")
        kommando=$(sed -n 's/^ExecStart=//p' "$enheter/$namn.service")
        [ -n "$sek" ] && [ -n "$kommando" ] || { echo "enheten $namn går inte att läsa" >&2; exit 1; }
        stoppa
        printf '#!/usr/bin/env bash\necho $$ > "%s/timer.pid"\nsleep %s\nrm -f "%s/timer.pid"\necho "--- klockan löste ut $(date +%%T)"\nexec %s\n' "$B" "$sek" "$B" "$kommando" > "$B/timer.sh"
        setsid bash "$B/timer.sh" >> "$B/overvakare.log" 2>&1 < /dev/null &
        sleep 0.3 ;;
      *)         # restart --no-block ENHET: "tjänsten" startar om själv
        kill -9 "$(cat "$B/robotd.pid" 2>/dev/null)" 2>/dev/null ;;
    esac ;;
  stop|disable)  # disable --now NAMN.timer: bara klockan, inte det den redan har startat
    stoppa ;;
  is-active)
    case "$2" in
      *.timer) if gar; then echo active; else echo inactive; fi ;;
      *) echo active ;;
    esac ;;
  show)     # show -p MainPID -p Restart ENHET, show -p SubState -p NextElapseUSecMonotonic NAMN.timer
    case "$*" in
      *MainPID*) echo "MainPID=$(cat "$B/robotd.pid" 2>/dev/null || echo 0)"; echo Restart=always ;;
      *.timer) if gar; then echo SubState=waiting; echo "NextElapseUSecMonotonic=1min 30s"; else echo SubState=dead; echo NextElapseUSecMonotonic=infinity; fi ;;
    esac ;;
  kill)     # kill -s SIGKILL ENHET
    kill -9 "$(cat "$B/robotd.pid" 2>/dev/null)" 2>/dev/null ;;
esac
exit 0
'''


def sha(fil):
    return hashlib.sha256(open(fil, 'rb').read()).hexdigest()


class Tjanst(threading.Thread):
    """Det systemd gör med robotd.service: startar programmet på sin plats, och igen när det slutar."""

    def __init__(self, bas, program, config):
        super().__init__(daemon=True)
        self.bas, self.program, self.config = bas, program, config
        self.stopp, self.starter, self.p = False, [], None

    def run(self):
        while not self.stopp:
            n = len(self.starter) + 1
            logg = open(f'{self.bas}/robotd-{n:02}.log', 'w')
            try:
                self.p = subprocess.Popen([self.program], env={**os.environ, 'ROBOTD_CONFIG': self.config, 'RUST_LOG': 'info'}, stdout=logg, stderr=subprocess.STDOUT)
            except OSError as e:
                logg.write(f'gick inte att starta: {e}\n')
                self.starter.append((sha(self.program), None))
                time.sleep(0.5)
                continue
            open(f'{self.bas}/robotd.pid', 'w').write(str(self.p.pid))
            self.starter.append((sha(self.program), self.p.pid))
            self.p.wait()
            time.sleep(0.5)

    def stoppa(self):
        self.stopp = True
        if self.p and self.p.poll() is None:
            self.p.kill()


class Robot:
    def __init__(self, port):
        self.port = port
        self.last, self.svar, self.s = {}, [], None
        self.bruten = False

    def anslut(self, tittare=False, langst=30):
        t0 = time.time()
        while True:
            try:
                s = ws_connect(self.port)
                ws_send(s, {'Connect': {'as_viewer': tittare, 'view_code': None, 'client': 'robotstyrning'}})
                return s
            except Exception:  # robotd svarar inte än (ws_connect ger upp efter 10 s)
                if time.time() - t0 > langst:
                    raise
                time.sleep(0.3)

    def ateranslut(self, langst=40):
        """Väntar tills roboten svarar igen (programmet har startat om) och ansluter som förare.
        Anslutningen ska hålla en stund: efter en återgång startar övervakaren om tjänsten, och
        den som hunnit ansluta strax före tappar då anslutningen en gång till."""
        t0 = time.time()
        while time.time() - t0 < langst:
            if self.s:
                try:
                    self.s.close()
                except OSError:
                    pass
            self.last.clear()
            try:
                self.s = self.anslut(langst=max(1.0, langst - (time.time() - t0)))
            except Exception:
                return False
            self.bruten = False
            if self.run(10, until=lambda: self.prog()) and not self.bruten:
                self.run(2.0)
                if not self.bruten:
                    return True
        return False

    def run(self, secs, cmd=None, until=None):
        t0 = time.time()
        while time.time() - t0 < secs:
            try:
                ws_send(self.s, cmd or control())
                m = ws_recv(self.s)
            except socket.timeout:
                continue
            except (OSError, ConnectionError):
                self.bruten = True
                return False
            if not m:
                continue
            if 'Status' in m:
                self.last.update(m['Status'])
            if 'ProgramSvar' in m:
                self.svar.append(m['ProgramSvar'])
            if until and until():
                return True
        return False

    def tappad(self, secs=20):
        t0 = time.time()
        while time.time() - t0 < secs:
            try:
                ws_send(self.s, control())
                ws_recv(self.s)
            except socket.timeout:
                continue
            except (OSError, ConnectionError):
                return True
        return False

    def prog(self):
        return self.last.get('program') or {}

    def lage(self):
        l = self.prog().get('lage', 'Vilar')
        return (l, {}) if isinstance(l, str) else next(iter(l.items()))

    def vanta(self, *namn, secs=40):
        self.run(secs, until=lambda: self.lage()[0] in namn)
        return self.lage()

    def redo(self):
        return self.run(20, until=lambda: self.prog().get('version') and not self.prog().get('sparrar'))

    def sok(self):
        self.run(0.8)
        ws_send(self.s, {'Program': 'Sok'})
        self.run(2.0, until=lambda: self.lage()[0] == 'Soker')
        return self.vanta('Aktuell', 'NyFinns', 'Hinder', secs=20)

    def uppdatera(self, version):
        self.svar.clear()
        ws_send(self.s, {'Program': {'Uppdatera': {'version': version}}})
        self.run(3.0, until=lambda: self.lage()[0] in ('Pagar', 'Vantar', 'Misslyckad') or self.svar)
        if self.svar:
            return ('Nej', self.svar[-1])
        return self.lage()


def main():
    bas = tempfile.mkdtemp(prefix='robotprogram_latsas_')
    port = 39_500 + os.getpid() % 100
    ok = True
    tjanst = None

    def check(namn, villkor, extra=''):
        nonlocal ok
        print(f"{'OK ' if villkor else 'FEL'} {namn} {extra if not villkor else ''}", flush=True)
        ok &= bool(villkor)

    try:
        for m in ('bin', 'srv', 'robot'):
            os.makedirs(f'{bas}/{m}')
        program = f'{bas}/bin/robotd'
        shutil.copy(f'{ROOT}/target/debug/robotd', program)
        subprocess.run(['strip', program], check=True)
        uppger = subprocess.run([program, '--version'], capture_output=True, text=True).stdout.split()
        if 'PROVBYGGE' not in uppger:
            print('robotd är inte byggd med provnyckeln. Kör: cargo build -p robotd --features provnyckel')
            sys.exit(1)
        R = uppger[0]
        if not re.fullmatch(r'\d+\.\d+\.\d+\+\d{12}', R):
            print(f'robotd uppger version {R!r} utan byggnummer (byggd utanför git?): provet behöver ett bygge med byggnummer.')
            sys.exit(1)
        original = open(program, 'rb').read()

        def robotd_med_version(version):
            """Samma program med en annan version: versionstexten byts i filen (lika lång)."""
            fil = f'{bas}/robotd-{version}'
            open(fil, 'wb').write(original.replace(R.encode(), version.encode()))
            os.chmod(fil, 0o755)
            assert subprocess.run([fil, '--version'], capture_output=True, text=True).stdout.split()[0] == version
            return fil

        def latsasprogram(version, annars):
            """Ett litet program som svarar rätt på --version men inte är robotd."""
            c = f'{bas}/latsas-{version}.c'
            open(c, 'w').write('#include <stdio.h>\n#include <string.h>\n#include <unistd.h>\n'
                               'int main(int n, char **a) { if (n > 1 && !strcmp(a[1], "--version")) { puts("%s"); return 0; } %s }\n' % (version, annars))
            ut = f'{bas}/latsas-{version}'
            subprocess.run(['cc', '-o', ut, c], check=True)
            return ut

        V = [R[:-12] + f'2099010100{n:02}' for n in range(10)]
        # Provnyckeln: fröet är sha256 av en känd text (samma som i robotuppdatering/src/beskrivning.rs).
        import base64
        fro = hashlib.sha256('SentinAnt provnyckel - INTE for riktiga uppdateringar'.encode()).digest()
        nyckel = f'{bas}/provnyckel.pem'
        with open(os.open(nyckel, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), 'w') as f:
            f.write('-----BEGIN PRIVATE KEY-----\n' + base64.encodebytes(bytes.fromhex('302e020100300506032b657004220420') + fro).decode() + '-----END PRIVATE KEY-----\n')

        def publicera(version, fil, paket=PAKET):
            namn = f'{paket}-{version.replace("+", "-")}-{PLATTFORM}'
            shutil.copy(fil, f'{bas}/srv/{namn}')
            subprocess.run([sys.executable, os.path.join(HAR, 'uppdatering_manifest.py'), '--mapp', f'{bas}/srv', '--paket', paket, '--version', version,
                            '--nyheter', 'Provversion', '--fil', f'{PLATTFORM}={namn}', '--nyckel', nyckel, '--tvinga'], check=True, stdout=subprocess.DEVNULL)
            return namn

        class Tyst(http.server.SimpleHTTPRequestHandler):
            def log_message(self, *a):
                pass
        httpd = http.server.ThreadingHTTPServer(('127.0.0.1', 0), functools.partial(Tyst, directory=f'{bas}/srv'))
        threading.Thread(target=httpd.serve_forever, daemon=True).start()

        # --- Låtsas-Car_Client, inställningarna och "systemd" ---
        open(f'{bas}/robot/fw_version', 'w').write('31.3')
        kort = Kort(f'{bas}/robot')
        open(f'{bas}/systemctl', 'w').write(SYSTEMCTL.replace('BASEN', bas))
        os.chmod(f'{bas}/systemctl', 0o755)
        cfg = {'robot_id': 'prov', 'bind_addr': f'127.0.0.1:{port}', 'car_client_addr': f'127.0.0.1:{kort.port}', 'car_client_id': 4,
               'video': {'enabled': False}, 'vehicle': {'steering_sensor': False},
               'firmware': {'variant': 'gamla-robant', 'kalla': f'http://127.0.0.1:{httpd.server_address[1]}/', 'mapp': f'{bas}/robot/robotuppdatering'},
               'program': {'systemctl': f'{bas}/systemctl', 'enhet': ENHET, 'rot': f'{bas}/rot', 'tidsgrans_s': TIDSGRANS, 'frisk_s': FRISK}}
        json.dump(cfg, open(f'{bas}/robot/config.json', 'w'))
        tillstand = f'{bas}/robot/robotuppdatering/program-{PAKET}.json'
        timerfil = f'{bas}/rot/etc/systemd/system/robotprogram-aterstall-{PAKET}.timer'
        tjanst = Tjanst(bas, program, f'{bas}/robot/config.json')
        tjanst.start()

        def systemctl():
            return open(f'{bas}/systemctl.log').read().splitlines() if os.path.exists(f'{bas}/systemctl.log') else []

        def las_tillstand():
            try:
                l = json.load(open(tillstand)).get('lage', 'Vilar')
                return l if isinstance(l, str) else next(iter(l))
            except (OSError, ValueError):
                return None

        r = Robot(port)
        check('roboten svarar och säger sin version', r.ateranslut() and r.prog().get('version') == R, r.prog())
        p = r.prog()
        check('status: plattform, provbygge, känd version', (p.get('plattform'), p.get('provbygge'), p.get('version_okand')) == (PLATTFORM, True, False), p)
        # Listan har bara SentinAnt-robotarnas program, i en hög version: en Lite-robot tar aldrig det.
        publicera(V[9], latsasprogram(V[9], 'return 1;'), paket='sentinant-robotd')
        check('den andra sortens robotprogram (sentinant-robotd) erbjuds aldrig', r.sok()[0] == 'Aktuell', r.lage())

        # --- 1. En ny version som fungerar, utan att någon ansluter igen ---
        print('--- En ny version som fungerar ---')
        ny1 = robotd_med_version(V[1])
        publicera(V[1], ny1)
        check('ny version hittas', r.sok() == ('NyFinns', {'version': V[1], 'nyheter': 'Provversion'}), r.lage())
        r.run(1.5, control(0.0, True))
        check('AKTIVERA syns som spärr', any('AKTIVERA' in s for s in r.prog().get('sparrar', [])), r.prog().get('sparrar'))
        nej = r.uppdatera(V[1])
        check('robotd vägrar uppdatera med AKTIVERA på', nej[0] == 'Nej' and not nej[1]['ok'] and 'AKTIVERA' in nej[1]['text'], nej)
        check('spärrarna släpper när roboten stått still', r.redo(), r.prog().get('sparrar'))
        tittare = r.anslut(tittare=True)
        ws_send(tittare, {'Program': {'Uppdatera': {'version': V[1]}}})
        svar = None
        for _ in range(40):
            try:
                m = ws_recv(tittare)
            except socket.timeout:
                continue
            if m and 'ProgramSvar' in m:
                svar = m['ProgramSvar']
                break
        check('bara föraren får begära uppdateringen', svar and not svar['ok'] and 'kör roboten' in svar['text'], svar)
        tittare.close()
        check('spärren släpper när tittaren kopplat från', r.redo(), r.prog().get('sparrar'))
        check('programmet orört så långt', sha(program) == hashlib.sha256(original).hexdigest() and not os.path.exists(timerfil))

        fore = len(tjanst.starter)
        check('uppdateringen börjar', r.uppdatera(V[1])[0] in ('Pagar', 'Vantar'), (r.lage(), r.svar))
        check('robotd avslutar sig när den nya versionen ligger på plats', r.tappad(30))
        check('den nya filen ligger på programmets plats och den gamla är sparad', sha(program) == sha(ny1) and sha(program + '.gammal') == hashlib.sha256(original).hexdigest())
        namn_timer = f'robotprogram-aterstall-{PAKET}.timer'
        # (Frågorna om tjänstens huvudprocess, `show -p MainPID -p Restart`, kommer före och räknas inte här.)
        utan_huvud = [a for a in systemctl() if 'MainPID' not in a]
        check('övervakaren startades före bytet, och klockan går', utan_huvud[:5] == ['daemon-reload', f'enable {namn_timer}', f'restart {namn_timer}', f'is-active {namn_timer}', f'show -p SubState -p NextElapseUSecMonotonic {namn_timer}'], systemctl())
        check('systemd tillfrågades om tjänstens huvudprocess före bytet', systemctl()[0] == f'show -p MainPID -p Restart {ENHET}', systemctl())
        tjanstfil = open(timerfil.replace('.timer', '.service')).read() if os.path.exists(timerfil.replace('.timer', '.service')) else ''
        check('övervakaren kör den GAMLA programfilen', f'ExecStart="{program}.gammal" --aterstall-om-obekraftad "{tillstand}"' in tjanstfil, tjanstfil)
        # Ingen ansluter: den nya versionen ska bekräfta sig ändå (robotd håller länken till
        # Car_Client själv under väntan, annars skulle styrkortet se tyst ut).
        t0 = time.time()
        while time.time() - t0 < TIDSGRANS - 2 and las_tillstand() != 'Klar':
            time.sleep(0.3)
        check('den nya versionen bekräftar sig utan att någon ansluter', las_tillstand() == 'Klar', (las_tillstand(), f'{time.time() - t0:.0f} s'))
        check('klockan är avstängd och enheterna borta', f'disable --now {namn_timer}' in systemctl() and not os.path.exists(timerfil) and not os.path.exists(f'{bas}/timer.pid'), systemctl())
        check('en omstart av programmet räckte', len(tjanst.starter) == fore + 1, tjanst.starter[fore:])
        check('roboten svarar med den nya versionen', r.ateranslut() and r.prog().get('version') == V[1] and r.lage() == ('Klar', {'version': V[1], 'fran': R}), (r.prog().get('version'), r.lage()))
        r.run(TIDSGRANS - FRISK)
        check('ingen återgång efter tidsgränsen', sha(program) == sha(ny1) and r.run(2.0, until=lambda: r.prog().get('version') == V[1]), r.prog())
        check('samma version igen är ingen uppdatering', r.sok()[0] == 'Aktuell', r.lage())

        # --- 2. En ny version som kraschar direkt ---
        print('--- En ny version som kraschar direkt ---')
        trasig = latsasprogram(V[2], 'return 1;')
        publicera(V[2], trasig)
        check('den trasiga versionen hittas (den svarar rätt på --version)', r.sok()[0] == 'NyFinns' and r.redo(), r.lage())
        fore = len(tjanst.starter)
        check('uppdateringen börjar', r.uppdatera(V[2])[0] in ('Pagar', 'Vantar'), (r.lage(), r.svar))
        check('robotd avslutar sig', r.tappad(30))
        t0 = time.time()
        check('roboten svarar igen (efter återgången)', r.ateranslut(langst=TIDSGRANS + 25), f'{time.time() - t0:.0f} s')
        check('den trasiga versionen startades om och om igen under tiden', sum(1 for s, _ in tjanst.starter[fore:] if s == sha(trasig)) >= 3, tjanst.starter[fore:])
        l = r.lage()
        check('roboten kör den förra versionen igen', r.prog().get('version') == V[1] and sha(program) == sha(ny1), r.prog())
        check('och säger att den gick tillbaka', l[0] == 'GickTillbaka' and l[1].get('version') == V[2] and l[1].get('fran') == V[1] and 'bekräftade inte' in l[1].get('text', ''), l)
        check('den avvisade versionen är antecknad', r.prog().get('avvisad') == V[2], r.prog())
        check('övervakaren städade efter sig', not os.path.exists(timerfil) and not os.path.exists(f'{bas}/timer.pid'))

        # --- 3. En ny version som hänger utan att krascha ---
        print('--- En ny version som hänger ---')
        hanger = latsasprogram(V[3], 'for (;;) pause();')
        publicera(V[3], hanger)
        check('den hängande versionen hittas', r.sok()[0] == 'NyFinns' and r.redo(), r.lage())
        fore = len(tjanst.starter)
        check('uppdateringen börjar', r.uppdatera(V[3])[0] in ('Pagar', 'Vantar'), (r.lage(), r.svar))
        check('robotd avslutar sig', r.tappad(30))
        check('roboten svarar igen (efter återgången)', r.ateranslut(langst=TIDSGRANS + 25))
        check('den hängande versionen startades en gång och dödades av övervakaren', [s for s, _ in tjanst.starter[fore:]] == [sha(hanger), sha(ny1)], tjanst.starter[fore:])
        l = r.lage()
        check('roboten kör den förra versionen igen och säger det', r.prog().get('version') == V[1] and sha(program) == sha(ny1) and l[0] == 'GickTillbaka' and l[1].get('version') == V[3], (r.prog().get('version'), l))
        check('tjänsten startades om med våld', f'kill -s SIGKILL {ENHET}' in systemctl() and f'restart --no-block {ENHET}' in systemctl())
        logg = open(f'{bas}/overvakare.log').read() if os.path.exists(f'{bas}/overvakare.log') else ''
        check('övervakaren var den gamla programfilen', logg.count('klockan löste ut') == 2 and logg.count('roboten har gått tillbaka') == 2, logg)

        # --- 4. Det som aldrig byts in ---
        print('--- Det som aldrig byts in ---')
        fore_sha, fore_starter = sha(program), len(tjanst.starter)

        def avvisas(namn, vantat):
            check(f'{namn}: hittas', r.sok()[0] == 'NyFinns' and r.redo(), r.lage())
            r.uppdatera(V[4])
            l = r.vanta('Misslyckad', 'Vantar', 'Klar', secs=30)
            check(f'{namn}: byts aldrig in', l[0] == 'Misslyckad' and vantat in l[1]['text'] and 'Ingenting har ändrats' in l[1]['text'], l)
            check(f'{namn}: programmet och klockan orörda', sha(program) == fore_sha and not os.path.exists(timerfil) and len(tjanst.starter) == fore_starter)

        publicera(V[4], latsasprogram(V[5], 'return 1;'))
        avvisas('fil som uppger en annan version', 'uppger version')
        namn4 = publicera(V[4], robotd_med_version(V[4]))
        data = bytearray(open(f'{bas}/srv/{namn4}', 'rb').read())
        data[len(data) // 2] ^= 1
        open(f'{bas}/srv/{namn4}', 'wb').write(data)
        avvisas('ändrad fil', 'stämmer inte med beskrivningen')
        check('roboten kör fortfarande samma version', r.prog().get('version') == V[1] and sha(program) == fore_sha, r.prog())
    finally:
        if tjanst:
            tjanst.stoppa()
        try:
            os.killpg(int(open(f'{bas}/timer.pid').read()), signal.SIGKILL)
        except (OSError, ValueError):
            pass
        if '--behall' in sys.argv or not ok:
            print(f'(mappen finns kvar i {bas})')
        else:
            shutil.rmtree(bas, ignore_errors=True)
    print('ALLT OK' if ok else 'NÅGOT SLOG FEL')
    sys.exit(0 if ok else 1)


if __name__ == '__main__':
    main()
