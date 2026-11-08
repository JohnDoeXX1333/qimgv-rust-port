// Qt goldens for qimgv scalingFilter levels 0 and 1 (ImageLib::scaled_Qt,
// qimgv/utils/imagelib.cpp:174-181). Build and run from this directory:
//   g++ -std=c++17 -fPIC gen_qt_goldens.cpp $(pkg-config --cflags --libs Qt6Gui) -o /tmp/gen_qt_goldens
//   /tmp/gen_qt_goldens
#include <QGuiApplication>
#include <QImage>
#include <cstdio>

int main(int argc, char **argv) {
    qputenv("QT_QPA_PLATFORM", "offscreen");
    QGuiApplication app(argc, argv);
    QImage src = QImage("source.png").convertToFormat(QImage::Format_ARGB32);
    struct Size { const char *name; int w, h; } sizes[] = {
        {"down4", 64, 48}, {"down075", 192, 144}, {"up2", 512, 384}};
    for (int level = 0; level <= 1; ++level) {
        auto mode = level ? Qt::SmoothTransformation : Qt::FastTransformation;
        for (auto &s : sizes) {
            QImage out = src.scaled(s.w, s.h, Qt::IgnoreAspectRatio, mode);
            out.convertToFormat(QImage::Format_RGBA8888)
                .save(QString("level%1_%2.png").arg(level).arg(s.name));
        }
    }
    std::printf("qt %s\n", qVersion());
    return 0;
}
