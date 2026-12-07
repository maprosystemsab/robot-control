/*
    Copyright 2016 Benjamin Vedder	benjamin@vedder.se

    This program is free software: you can redistribute it and/or modify
    it under the terms of the GNU General Public License as published by
    the Free Software Foundation, either version 3 of the License, or
    (at your option) any later version.

    This program is distributed in the hope that it will be useful,
    but WITHOUT ANY WARRANTY; without even the implied warranty of
    MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
    GNU General Public License for more details.

    You should have received a copy of the GNU General Public License
    along with this program.  If not, see <http://www.gnu.org/licenses/>.
    */

#include "tcpserversimple.h"
#include "nodstopp_regel.h"
#include <QDebug>
#include <QLocalSocket>
#include <QElapsedTimer>
#include <memory>

#ifdef Q_OS_LINUX
#include <sys/socket.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#endif

/**
 * Constructor for TcpServerSimple.
 * Initializes TCP server, packet handler, and sets up signal-slot connections.
 * 
 * @param parent Parent QObject
 */
TcpServerSimple::TcpServerSimple(QObject *parent) : QObject(parent)
{
    // Create TCP server
    mTcpServer = new QTcpServer(this);
    
    // Create packet handler
    mPacket = new Packet(this);
    
    // Initialize state
    mTcpSocket = 0;
    mUsePacket = false;

    // ROS 2-utgången (granskningen 2026-11-24, H-C5): bara med CARCLIENT_ROS2=1, som
    // ROS 2-ingången i carclient.cpp. Förut försökte varje paket till RCS ansluta med
    // waitForConnected(3000), vilket kunde frysa huvudtråden (även nödstoppet) i 3 s per paket.
    mRos2Pa = qEnvironmentVariableIntValue("CARCLIENT_ROS2") == 1;
    mRos2Socket = nullptr;

    // Connect signals
    connect(mTcpServer, SIGNAL(newConnection()), this, SLOT(newTcpConnection()));
    connect(mPacket, SIGNAL(dataToSend(QByteArray&)),
            this, SLOT(dataToSend(QByteArray&)));

    // Stoppkanalen: påminn klienterna som bara får stoppa var 5:e sekund.
    mStoppPaminnelse = new QTimer(this);
    connect(mStoppPaminnelse, &QTimer::timeout, this, [this]() {
        const QList<QTcpSocket*> alla = mStoppklienter;   // kan ändras under loopen
        for (QTcpSocket *s : alla) {
            paminnStoppklient(s);
        }
    });
    mStoppPaminnelse->start(5000);
}

/**
 * Start TCP server on specified port and address.
 * 
 * @param port TCP port to listen on
 * @param addr Network address to bind to (default: Any)
 * @return true if server started successfully, false otherwise
 */
bool TcpServerSimple::startServer(int port, QHostAddress addr)
{
	qDebug() << "in TcpServerSimple::startServer";
	qDebug() << "(adress: " << addr << ", port: " << port;
    
    // Start listening on specified address and port
    if (!mTcpServer->listen(addr,  port)) {
        return false;
    }
    return true;
}

/**
 * Stop the TCP server and clean up the connection.
 * Closes the server, notifies about disconnection, and deletes the socket.
 */
void TcpServerSimple::stopServer()
{
//	qDebug() << "in TcpServerSimple::stoptServer";
    // Close the server
    mTcpServer->close();

    // Clean up the client connection
    if (mTcpSocket) {
        // Notify about disconnection
        emit connectionChanged(false, mTcpSocket->peerAddress().toString());
        
        // Close and delete the socket
        mTcpSocket->close();
        delete mTcpSocket;
        mTcpSocket = 0;
    }
}

/**
 * Send data to the connected client.
 * Also forwards data to ROS 2 channel if available.
 * 
 * @param data Data to send
 * @return true if data was sent successfully, false if no client connected
 */
bool TcpServerSimple::sendData(const QByteArray &data)
{
//    qDebug() << "in TcpServerSimple::sendData: " << data;
    bool res = false;

    // Send data to connected client if available
    if (mTcpSocket) {
        mTcpSocket->write(data);
        sendMessageToRos2(data);
        res = true;
    }

    return res;
}

void TcpServerSimple::sendMessageToRos2(const QByteArray& data)
{
    if (!mRos2Pa) {
        return;
    }
    // En bestående anslutning som byggs upp utan att vänta. Saknas lyssnaren försöker vi
    // igen högst varannan sekund; paket som kommer under tiden slängs (inget köas).
    static QElapsedTimer senastForsok;
    if (!mRos2Socket) {
        mRos2Socket = new QLocalSocket(this);
    }
    if (mRos2Socket->state() == QLocalSocket::UnconnectedState) {
        if (!senastForsok.isValid() || senastForsok.elapsed() > 2000) {
            senastForsok.start();
            mRos2Socket->connectToServer("carclient_ros2_channel");
        }
        return;
    }
    if (mRos2Socket->state() != QLocalSocket::ConnectedState) {
        return;
    }
    // Lyssnaren läser inte: släpp hellre data än att låta bufferten växa.
    if (mRos2Socket->bytesToWrite() > 65536) {
        mRos2Socket->abort();
        return;
    }
    mRos2Socket->write(data);
}

QString TcpServerSimple::errorString()
{
    return mTcpServer->errorString();
}

Packet *TcpServerSimple::packet()
{
    return mPacket;
}

void TcpServerSimple::newTcpConnection()
{
    QTcpSocket *socket = mTcpServer->nextPendingConnection();
    if (!socket) {
        return;
    }
    socket->setSocketOption(QAbstractSocket::LowDelayOption, true);
    enableKeepalive(socket);

    // Återanslutning efter en halvöppet tappad 4G-länk: den gamla socketen
    // kan annars ligga kvar i minuter (ingen FIN/RST) och blockera
    // återanslutning (RControlStation fick "TCP Error" och Car_Client verkade
    // hänga sig), och dess buffrade gamla styrkommandon skulle flusha som en
    // skur när länken kom tillbaka -> roboten ryckte till. Vi låter därför en
    // ny anslutning ta över den gamla och slänga den direkt så buffern dör.
    //
    // MEN bara från SAMMA peer-IP (samma operatör som återansluter). En annan
    // peer på WG-nätet får INTE kapa en aktiv styrsession - den avvisas och får
    // vänta tills keepalive (~6 s) städat bort en verkligt död anslutning.
    // (Styrkanalen har ingen egen autentisering; WG är förtroendegränsen, men
    // tyst övertagande mellan olika peers vore en onödig kapningsyta.)
    if (mTcpSocket) {
        if (socket->peerAddress() != mTcpSocket->peerAddress()) {
            // Förut avvisades den andra datorn helt, och kunde då inte heller stoppa roboten
            // (riskanalysen F10). Nu får den en stoppkanal: bara ÅTERSTÄLL/STOPP (76) går fram.
            qDebug() << "Ny anslutning från" << socket->peerAddress().toString()
                     << "medan" << mTcpSocket->peerAddress().toString()
                     << "styr: får bara stoppa (stoppkanalen)";
            laggTillStoppklient(socket);
            return;
        }
        qDebug() << "Samma peer återansluter, tar över gammal socket från"
                 << mTcpSocket->peerAddress().toString();
        dropSocket(mTcpSocket);
    }

    mTcpSocket = socket;
    connect(mTcpSocket, SIGNAL(readyRead()), this, SLOT(tcpInputDataAvailable()));
    connect(mTcpSocket, SIGNAL(disconnected()),
            this, SLOT(tcpInputDisconnected()));
    // Qt 6 har ingen signal error(...) (granskningen L-C2): förut kördes tcpInputError aldrig.
    connect(mTcpSocket, &QAbstractSocket::errorOccurred,
            this, &TcpServerSimple::tcpInputError);
    emit connectionChanged(true, mTcpSocket->peerAddress().toString());
}

void TcpServerSimple::tcpInputDisconnected()
{
    QTcpSocket *socket = qobject_cast<QTcpSocket*>(sender());
    if (!socket) {
        socket = mTcpSocket;
    }
    dropSocket(socket);
}

// Städar bort en socket en gång: kopplar loss signalerna (så vi inte får
// dubbla anrop från abort), avbryter, raderar och meddelar frånkoppling.
// Adressen plockas ut innan abort() eftersom den nollas då.
void TcpServerSimple::dropSocket(QTcpSocket *socket)
{
    if (!socket) {
        return;
    }
    QString addr = socket->peerAddress().toString();
    const bool varForare = socket == mTcpSocket;
    if (varForare) {
        mTcpSocket = 0;
    }
    disconnect(socket, 0, this, 0);
    socket->abort();
    socket->deleteLater();
    emit connectionChanged(false, addr);
    // Föraren borta: stoppklienterna kopplas ner, så att de ser det och kan ansluta på nytt
    // som förare. De tas aldrig upp till förare av sig själva (deras program kan ha gamla
    // värden kvar och borde inte plötsligt börja styra).
    if (varForare) {
        slappAllaStoppklienter();
    }
}

// ---------------------------------------------------------------------------
// Stoppkanalen (riskanalysen F10, åtgärd A6 2026-12-05)
//
// Car_Client tar en förare åt gången. En anslutning från en annan dator medan någon styr
// avvisades förut helt, och den datorn kunde då inte heller stoppa roboten. Nu hålls den
// öppen som stoppklient (högst fyra): allt den skickar kastas utom CMD_EMERGENCY_STOP (76),
// som går till styrkortet utan ÅTERSTÄLL-flaggan (allt stannar direkt). Stoppklienten kan
// alltså aldrig släppa en spärr; det gör bara förarens ÅTERSTÄLL ([id][76][1]). Stoppklienten får [id][148][1] och en
// textrad direkt och var 5:e sekund, så att programmet där kan visa att bara STOPP går fram
// (SentinAnt Lite visar en STOPP-knapp; RControlStation visar texten i terminalen, och dess
// STOPP-knapp skickar 76).
// ---------------------------------------------------------------------------

void TcpServerSimple::laggTillStoppklient(QTcpSocket *socket)
{
    if (mStoppklienter.size() >= 4) {
        qDebug() << "Stoppkanalen full, avvisar" << socket->peerAddress().toString();
        socket->abort();
        socket->deleteLater();
        return;
    }
    const QString addr = socket->peerAddress().toString();
    Packet *avkodare = new Packet(socket);
    connect(socket, &QTcpSocket::readyRead, avkodare, [socket, avkodare]() {
        avkodare->processData(socket->readAll());
    });
    auto senast = std::make_shared<QElapsedTimer>();
    connect(avkodare, &Packet::packetReceived, this, [this, addr, senast](QByteArray &pkt) {
        // Bara stopp härifrån: ÅTERSTÄLL-flaggan tas bort, så att en dator som inte styr
        // aldrig kan släppa en spärr (varken Car_Clients eller firmwarens). Högst ett stopp
        // var 200:e ms, så att en klient inte kan fylla seriellänken till kortet.
        if (nsBedom(pkt).stopp && pkt.size() >= 2 && (quint8)pkt[1] == 76
                && (!senast->isValid() || senast->elapsed() >= 200)) {
            senast->start();
            emit stoppFranAnnan(nsUtanAterstall(pkt), addr);
        }
    });
    connect(avkodare, &Packet::dataToSend, socket, [socket](QByteArray &d) {
        socket->write(d);
    });
    connect(socket, &QTcpSocket::disconnected, this, [this, socket]() { slappStoppklient(socket); });
    connect(socket, &QAbstractSocket::errorOccurred, this, [this, socket]() { slappStoppklient(socket); });
    mStoppklienter.append(socket);
    paminnStoppklient(socket);
}

void TcpServerSimple::paminnStoppklient(QTcpSocket *socket)
{
    Packet *avkodare = socket->findChild<Packet*>();
    if (!avkodare) {
        return;
    }
    QByteArray kanal;
    kanal.append((char)mBilId);
    kanal.append((char)NS_CMD_STOPPKANAL);
    kanal.append((char)1);
    avkodare->sendPacket(kanal);

    QByteArray text;
    text.append((char)mBilId);
    text.append((char)0);   // CMD_PRINTF
    text.append(QString("Car_Client: en annan dator styr roboten (%1). Härifrån går bara STOPP fram.")
                    .arg(mTcpSocket ? mTcpSocket->peerAddress().toString() : QString("?")).toUtf8());
    avkodare->sendPacket(text);
}

void TcpServerSimple::slappStoppklient(QTcpSocket *socket)
{
    if (!mStoppklienter.removeOne(socket)) {
        return;
    }
    qDebug() << "Stoppklient borta:" << socket->peerAddress().toString();
    disconnect(socket, 0, this, 0);
    socket->abort();
    socket->deleteLater();
}

void TcpServerSimple::slappAllaStoppklienter()
{
    const QList<QTcpSocket*> alla = mStoppklienter;
    for (QTcpSocket *s : alla) {
        slappStoppklient(s);
    }
}

// Snabb keepalive: upptäck en halvöppet död 4G-länk på ~6 s även om klienten
// aldrig återansluter, så den städas bort och roboten bromsas.
void TcpServerSimple::enableKeepalive(QTcpSocket *socket)
{
    if (!socket) {
        return;
    }
    socket->setSocketOption(QAbstractSocket::KeepAliveOption, 1);
#ifdef Q_OS_LINUX
    int fd = socket->socketDescriptor();
    if (fd >= 0) {
        int idle = 3;   // börja proba efter 3 s tystnad
        int intvl = 1;  // proba var 1:e sekund
        int cnt = 3;    // 3 missade prob -> död (~6 s totalt)
        setsockopt(fd, IPPROTO_TCP, TCP_KEEPIDLE, &idle, sizeof(idle));
        setsockopt(fd, IPPROTO_TCP, TCP_KEEPINTVL, &intvl, sizeof(intvl));
        setsockopt(fd, IPPROTO_TCP, TCP_KEEPCNT, &cnt, sizeof(cnt));
        // Keepalive verkar bara när ingen data väntar på kvittens. Car_Client skickar hela
        // tiden (nödstoppsstatus, tillstånd), och då gäller omsändningstiden tcp_retries2,
        // ca 15 min (granskningen 2026-11-24, H-C1). TCP_USER_TIMEOUT: osänd/okvitterad
        // data i 5 s -> anslutningen dör. Länkvakten i carclient.cpp stoppar redan efter 2 s.
        unsigned int userTimeout = 5000;
        setsockopt(fd, IPPROTO_TCP, TCP_USER_TIMEOUT, &userTimeout, sizeof(userTimeout));
    }
#endif
}

void TcpServerSimple::tcpInputDataAvailable()
{
//	qDebug() << "in TcpServerSimple::tcpInputDataAvailable";
    QByteArray data = mTcpSocket->readAll();
    emit dataRx(data);

    if (mUsePacket) {
//        qDebug() << "use Packet";
        mPacket->processData(data);
    } else {
//    	qDebug() << "do not use Packet";
    }
}

void TcpServerSimple::tcpInputError(QAbstractSocket::SocketError socketError)
{
    qDebug() << "TCP-socketfel:" << socketError << "- städar bort anslutningen";
    QTcpSocket *socket = qobject_cast<QTcpSocket*>(sender());
    if (!socket) {
        socket = mTcpSocket;
    }
    dropSocket(socket);
}

bool TcpServerSimple::isClientConnected() const
{
    return mTcpSocket != 0;
}

// Länkvakten (carclient.cpp): släpp en tyst anslutning så att RCS kan ansluta på nytt.
void TcpServerSimple::dropClient()
{
    dropSocket(mTcpSocket);
}

void TcpServerSimple::dataToSend(QByteArray &data)
{
    sendData(data);
}

bool TcpServerSimple::usePacket() const
{
    return mUsePacket;
}

void TcpServerSimple::setUsePacket(bool usePacket)
{
    mUsePacket = usePacket;
}
