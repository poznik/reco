using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Reco.App;

/// <summary>Новая версия Reco: одна и та же кнопка в заголовке окна и в панели у значка. Правила — у <c>reco.exe</c>.</summary>
public static class Updates
{
    public static JsonNode? Now => Hub.State?["update"];

    /// <summary>none, offer, downloading, ready, waiting, installing, failed.</summary>
    public static string Look => Now.Str("look") ?? "none";

    public static bool Any => Look != "none";

    public static string Version => Now.Str("version") ?? "";

    /// <summary>От чего зависит вид кнопки. Проценты меняются на месте.</summary>
    public static string Shape => $"{Look} {Version}";

    public static string Percent => $"{Now.Num("part") * 100:0} %";

    /// <summary>«Поставь новую версию». Не скачана — скачает и поставит, идёт запись — дождётся конца.</summary>
    public static Task Install() => Ask("update");

    public static Task Check() => Ask("update_check");

    private static async Task Ask(string what)
    {
        await Api.Ask(what);
        // обновление живёт в своём потоке и берётся за просьбу своим ходом
        await Task.Delay(150);
        await Hub.Refresh();
    }

    /// <summary>Кнопка или слова о том, что делается. <paramref name="tight"/> — места хватает только на значок.</summary>
    public static FrameworkElement? Button(Action press, Action<Action> live, bool tight = false)
    {
        FrameworkElement Press(string text, string glyph, string tip, string look = "accent")
        {
            var button = Ui.Push(text, press, glyph, look);
            if (tight)
            {
                button.Content = Ui.Icon(glyph, 14, look == "accent" ? "onaccent" : "text");
                button.Padding = new Thickness(8, 5, 8, 6);
            }

            button.Height = 32;
            return button.With(b => ToolTipService.SetToolTip(b, tip));
        }

        FrameworkElement Say_(FrameworkElement sign, TextBlock? words, string tip)
        {
            var row = Ui.Row(8, sign, words);
            row.Padding = new Thickness(8, 0, 8, 0);
            row.Background = new Microsoft.UI.Xaml.Media.SolidColorBrush(Microsoft.UI.Colors.Transparent);
            return row.With(r => ToolTipService.SetToolTip(r, tip));
        }

        TextBlock? Words(string text) => tight ? null : Ui.Text(text, 12, "text2", wrap: false);
        switch (Look)
        {
            case "ready":
                return Press("Обновить", Glyph.Refresh, $"Поставить Reco {Version}. Займёт несколько секунд, окно откроется снова");
            case "offer":
                return Press("Обновить", Glyph.Download, $"Скачать и поставить Reco {Version}, {Now.Num("mb"):0} МБ");
            case "failed":
                return Press("Повторить", Glyph.Warn, $"Reco {Version} не поставился. Нажми, чтобы повторить", "");
            case "downloading":
                // проценты нужны и в узком окне: без них не видно, что дело идёт
                var part = Ui.Text(Percent, 12, "text2", wrap: false);
                live(() => part.Text = Percent);
                return Say_(Ui.Ring(), part, $"Скачивается Reco {Version}");
            case "waiting":
                return Say_(Ui.Icon(Glyph.History, 14, "text2"), Words("После записи"), $"Reco {Version} поставится сам, когда закончатся запись и обработка");
            case "installing":
                return Say_(Ui.Ring(), Words("Обновляю…"), $"Ставится Reco {Version}");
            default:
                return null;
        }
    }
}
