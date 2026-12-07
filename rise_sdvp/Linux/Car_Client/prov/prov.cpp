// Prov för nodstopp_regel (se prov.pro). Ingen hårdvara behövs.
#include <QCoreApplication>
#include <QtEndian>
#include <cstdio>
#include "nodstopp_regel.h"
#include "tcpserversimple.h"
#include "packet.h"
#include <QEventLoop>
#include <QTcpSocket>
#include <QTimer>

static int fel = 0;
static void prov(const char *namn, bool ok)
{
    std::printf("%s %s\n", ok ? "ok  " : "FEL ", namn);
    if (!ok) {
        fel++;
    }
}

static QByteArray adv(quint8 aktivitet, qint32 v)
{
    QByteArray p;
    p.append((char)4);
    p.append((char)125);
    p.append((char)aktivitet);
    for (int i = 3; i >= 0; i--) {
        p.append((char)((v >> (8 * i)) & 0xFF));
    }
    return p;
}

static QByteArray pkt(quint8 cmd, QByteArray data = QByteArray())
{
    QByteArray p;
    p.append((char)4);
    p.append((char)cmd);
    p.append(data);
    return p;
}

int main(int argc, char **argv)
{
    QCoreApplication app(argc, argv);

    prov("fart 0 är stopp, inte körning, inte återställ",
         nsBedom(adv(10, 0)).stopp && !nsBedom(adv(10, 0)).korning && !nsBedom(adv(10, 0)).aterstall);
    prov("fart är körning", nsBedom(adv(10, 300000)).korning);
    prov("styrning 0 är körning (ingen stopp)", nsBedom(adv(11, 0)).korning && !nsBedom(adv(11, 0)).stopp);
    prov("autopilot av är stopp", nsBedom(pkt(59, QByteArray(2, 0))).stopp);
    prov("autopilot på är körning", nsBedom(pkt(59, QByteArray("\x01\x00", 2))).korning);
    prov("76 är stopp men inte återställ", nsBedom(pkt(76)).stopp && !nsBedom(pkt(76)).aterstall && !nsBedom(pkt(76)).korning);
    prov("[76][1] är ÅTERSTÄLL", nsBedom(pkt(76, QByteArray(1, 1))).stopp && nsBedom(pkt(76, QByteArray(1, 1))).aterstall);
    prov("[76][0] är inte ÅTERSTÄLL", !nsBedom(pkt(76, QByteArray(1, 0))).aterstall);
    prov("RCS broms är körning (styr hjulen) och stopp, inte återställ",
         nsBedom(pkt(121, QByteArray("\x03\x00\x00\x00\x00", 5))).korning && !nsBedom(pkt(121, QByteArray("\x03\x00\x00\x00\x00", 5))).aterstall);
    prov("hydraulik är körning", nsBedom(pkt(88, QByteArray(4, 0))).korning);
    prov("elverk start är körning", nsBedom(pkt(152, QByteArray(1, 1))).korning);
    prov("elverk stopp är inte körning", !nsBedom(pkt(152, QByteArray(1, 2))).korning);
    prov("terminal gen start är körning", nsBedom(pkt(1, "gen start")).korning);
    prov("terminal vinkel är ingenting", !nsBedom(pkt(1, "vinkel")).korning);
    prov("tillståndsfråga är ingenting", !nsBedom(pkt(120)).korning && !nsBedom(pkt(120)).stopp);
    prov("heartbeat är ingenting", !nsBedom(pkt(89)).korning);
    prov("kort paket är ingenting", !nsBedom(QByteArray(1, 4)).korning);

    // Spärren (A1): körning spärras utom i OK; bara 76 släpper, och bara när knappen är ute.
    {
        const QByteArray noll = adv(10, 0), gas = adv(10, 300000), nod = pkt(76, QByteArray(1, 1)), apAv = pkt(59, QByteArray(2, 0));
        const QByteArray stopp76 = pkt(76);
        const QByteArray broms = pkt(121, QByteArray("\x03\x00\x00\x00\x00", 5));
        prov("OK: gas går igenom", !nsSparr(NsSparrLage::Ok, gas).sparras);
        prov("intryckt: gas spärras", nsSparr(NsSparrLage::Intryckt, gas).sparras);
        prov("intryckt: fart 0 går igenom", !nsSparr(NsSparrLage::Intryckt, noll).sparras);
        prov("intryckt: 76 går igenom men släpper inte", !nsSparr(NsSparrLage::Intryckt, nod).sparras && !nsSparr(NsSparrLage::Intryckt, nod).slapp);
        prov("fel: 76 släpper inte", !nsSparr(NsSparrLage::Fel, nod).slapp);
        prov("spärrad: fart 0 går igenom men släpper INTE", !nsSparr(NsSparrLage::Sparrad, noll).sparras && !nsSparr(NsSparrLage::Sparrad, noll).slapp);
        prov("spärrad: autopilot av släpper inte", !nsSparr(NsSparrLage::Sparrad, apAv).slapp);
        prov("spärrad: RCS broms spärras och släpper inte", nsSparr(NsSparrLage::Sparrad, broms).sparras && !nsSparr(NsSparrLage::Sparrad, broms).slapp);
        prov("spärrad: gas spärras", nsSparr(NsSparrLage::Sparrad, gas).sparras);
        prov("spärrad: vanligt 76 går igenom men släpper INTE", !nsSparr(NsSparrLage::Sparrad, stopp76).sparras && !nsSparr(NsSparrLage::Sparrad, stopp76).slapp);
        prov("spärrad: ÅTERSTÄLL släpper och går igenom", nsSparr(NsSparrLage::Sparrad, nod).slapp && !nsSparr(NsSparrLage::Sparrad, nod).sparras);
    }

    // Ett 143 till klienterna: Car_Clients eget läge och firmwarens (DI1) slås ihop, det
    // värsta gäller (fel > intryckt > spärrad > ok). Granskningen: två 143 omväxlande fick
    // RCS knapp att växla STOPP/ÅTERSTÄLL.
    prov("värst: ok + spärrad = spärrad", nsVarstLage(0, 2) == 2 && nsVarstLage(2, 0) == 2);
    prov("värst: spärrad + intryckt = intryckt", nsVarstLage(2, 1) == 1 && nsVarstLage(1, 2) == 1);
    prov("värst: fel slår allt", nsVarstLage(1, 3) == 3 && nsVarstLage(3, 0) == 3);
    prov("värst: ok + ok = ok", nsVarstLage(0, 0) == 0);
    prov("värst: okänt räknas som fel", nsVarstLage(0, 9) == 3);

    // Stoppet från stoppkanalen (A6): körning spärras tills föraren skickar 76.
    {
        bool stoppad = true;
        prov("stoppad: gas spärras", nsAnnanStopp(stoppad, adv(10, 300000)) && stoppad);
        prov("stoppad: fart 0 går igenom och släpper inte", !nsAnnanStopp(stoppad, adv(10, 0)) && stoppad);
        prov("stoppad: autopilot på spärras", nsAnnanStopp(stoppad, pkt(59, QByteArray("\x01\x00", 2))) && stoppad);
        prov("stoppad: vanligt 76 släpper inte", !nsAnnanStopp(stoppad, pkt(76)) && stoppad);
        prov("stoppad: förarens ÅTERSTÄLL släpper och går igenom", !nsAnnanStopp(stoppad, pkt(76, QByteArray(1, 1))) && !stoppad);
        prov("inte stoppad: gas går igenom", !nsAnnanStopp(stoppad, adv(10, 300000)));
    }

    // Stoppkanalen (A6) mot den riktiga TcpServerSimple: en förare och en dator till.
    {
        auto vanta = [](int ms) { QEventLoop l; QTimer::singleShot(ms, &l, &QEventLoop::quit); l.exec(); };
        TcpServerSimple server;
        server.setUsePacket(true);
        server.setBilId(4);
        prov("servern startar", server.startServer(18399, QHostAddress::LocalHost));
        QList<QByteArray> stopp;
        QObject::connect(&server, &TcpServerSimple::stoppFranAnnan, [&](QByteArray p, QString) { stopp.append(p); });
        QList<QByteArray> franForare;
        QObject::connect(server.packet(), &Packet::packetReceived, [&](QByteArray &p) { franForare.append(p); });

        QTcpSocket forare;
        forare.connectToHost(QHostAddress::LocalHost, 18399);
        vanta(200);
        prov("föraren ansluten", server.isClientConnected());

        // Den andra datorn: samma adress (127.0.0.1) räknas som samma dator och tar över, så
        // den ansluter från 127.0.0.2.
        QTcpSocket annan;
        annan.bind(QHostAddress("127.0.0.2"));
        annan.connectToHost(QHostAddress::LocalHost, 18399);
        Packet avkodare;
        QList<QByteArray> tillAnnan;
        QObject::connect(&annan, &QTcpSocket::readyRead, [&]() { avkodare.processData(annan.readAll()); });
        QObject::connect(&avkodare, &Packet::packetReceived, [&](QByteArray &p) { tillAnnan.append(p); });
        QObject::connect(&avkodare, &Packet::dataToSend, [&](QByteArray &d) { annan.write(d); });
        vanta(300);
        prov("den andra datorn hålls öppen (stoppklient)", annan.state() == QAbstractSocket::ConnectedState && server.antalStoppklienter() == 1);
        prov("föraren är kvar", server.isClientConnected());
        bool kanal = false, text = false;
        for (const QByteArray &p : tillAnnan) {
            kanal |= p.size() >= 3 && (quint8)p[1] == NS_CMD_STOPPKANAL && (quint8)p[0] == 4;
            text |= p.size() >= 2 && (quint8)p[1] == 0 && QString::fromUtf8(p.mid(2)).contains("bara STOPP");
        }
        prov("stoppklienten får [id][148][1] och texten", kanal && text);

        avkodare.sendPacket(adv(10, 300000));
        avkodare.sendPacket(pkt(59, QByteArray("\x01\x00", 2)));
        vanta(200);
        prov("körning från stoppklienten går inte fram", stopp.isEmpty() && franForare.isEmpty());
        avkodare.sendPacket(pkt(76, QByteArray(1, 1)));
        vanta(200);
        prov("STOPP från stoppklienten går fram, utan återställningsflaggan", stopp.size() == 1 && stopp[0] == pkt(76));
        prov("och inte som förarens kommando", franForare.isEmpty());

        forare.disconnectFromHost();
        vanta(300);
        prov("föraren borta: stoppklienten kopplas ner", annan.state() != QAbstractSocket::ConnectedState && server.antalStoppklienter() == 0);
        server.stopServer();
    }

    std::printf(fel ? "\n%d FEL\n" : "\nAlla prov OK\n", fel);
    return fel ? 1 : 0;
}
