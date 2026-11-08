// Writes a [Scripts] array the way qimgv does (Settings::saveScripts, main.cpp operators).
#include <QCoreApplication>
#include <QSettings>
#include <QDataStream>
#include <QMetaType>
class Script { public: QString command; bool blocking = false; };
Q_DECLARE_METATYPE(Script)
QDataStream& operator<<(QDataStream& out, const Script& v) { out << v.command << v.blocking; return out; }
QDataStream& operator>>(QDataStream& in, Script& v) { in >> v.command; in >> v.blocking; return in; }
int main(int argc, char** argv) {
    QCoreApplication app(argc, argv);
    qRegisterMetaType<Script>("Script");
    QSettings s(argv[1], QSettings::IniFormat);
    s.beginGroup("Scripts");
    s.beginWriteArray("script");
    s.setArrayIndex(0); s.setValue("name", "edit"); s.setValue("value", QVariant::fromValue(Script{"gimp \"%file%\"", false}));
    s.setArrayIndex(1); s.setValue("name", "echo, ä"); s.setValue("value", QVariant::fromValue(Script{"/bin/echo hi %file%", true}));
    s.endArray(); s.endGroup(); s.sync();
    return 0;
}
