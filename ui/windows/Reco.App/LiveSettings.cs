using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Reco.App;

/// <summary>Раздел «Живой текст». Макет prototype/ui/live.html.</summary>
public sealed partial class SettingsPage
{
    private void LiveText()
    {
        var (on, over) = (Hub.Settings.Is("live"), Hub.Settings.Is("bubbles"));
        Add(Note("Слова появляются прямо во время созвона, без имён собеседников. Точный текст с именами Reco, как и раньше, готовит после встречи."));
        Add(Setting.Of(Glyph.Talk, "Живой текст", "В панели у значка. Около 290 МБ памяти и до половины ядра процессора, только пока идёт созвон",
            Ui.Switch("Живой текст", on, v => Set("live", v, draw: true)), on ? LiveModel(() => Draw()) : null, folds: false));
        if (!on)
        {
            return;
        }

        Add(Setting.Of(Glyph.Text, "Облачка над виджетом", "Последние фразы поверх окон. Мышь проходит сквозь них, на показе экрана их не видно",
            Ui.Switch("Облачка над виджетом", over, v => Set("bubbles", v, draw: true)), folds: false));
        if (!over)
        {
            return;
        }

        var look = Hub.Settings?["bubble_look"];
        void Change(string key, JsonNode? value, bool draw = false)
        {
            var next = Hub.Settings?["bubble_look"]?.DeepClone().AsObject() ?? [];
            next[key] = value;
            Set("bubble_look", next, draw);
        }

        Setting Row(string name, string? about, FrameworkElement control) => new(null, name, about, control, card: false) { Folds = false, MinHeight = 56 };
        Setting Choose(string key, string name, string? about, bool number, params (string Id, string Text)[] options) =>
            Row(name, about, Ui.Pick(name, options, number ? look.Num(key).ToString("0") : look.Str(key), v => Change(key, number ? int.Parse(v) : v, key == "show")));
        Add(Ui.Head("Как ведут себя облачка"));
        var rows = new List<UIElement> { Choose("show", "Текст появляется", null, false, ("type", "Печатается по буквам"), ("word", "По словам"), ("full", "Готовым предложением")) };
        if (look.Str("show") == "type")
        {
            rows.Add(Choose("speed", "Скорость печати", "За быстрой речью печать ускоряется сама", true, ("22", "Спокойно"), ("38", "Обычно"), ("70", "Быстро")));
        }

        rows.Add(Choose("keep", "Облачко держится", "После последнего слова", true, ("3", "3 секунды"), ("6", "6 секунд"), ("10", "10 секунд"), ("0", "Пока не вытеснит новое")));
        rows.Add(Choose("count", "Сколько облачков сразу", null, true, ("1", "Одно"), ("2", "Два"), ("3", "Три"), ("5", "Пять")));
        rows.Add(Choose("whose", "Чьи слова показывать", null, false, ("them", "Собеседников"), ("all", "Всех, и мои тоже")));
        Add(Group(rows));

        Add(Ui.Head("Как выглядят"));
        var percent = Ui.Text($"{look.Num("plate"):0} %", color: "text2", wrap: false);
        (percent.Width, percent.TextAlignment, percent.VerticalAlignment) = (44, TextAlignment.Right, VerticalAlignment.Center);
        var plate = new Slider { Minimum = 0, Maximum = 100, StepFrequency = 5, Width = 140, Value = look.Num("plate"), IsThumbToolTipEnabled = false }.Named("Плотность подложки");
        // пока ползунок тянут, записывать каждое деление незачем
        var rest = new Beat(250, () => Hub.Safely("подложка", () => Change("plate", (int)plate.Value)), once: true);
        plate.ValueChanged += (_, e) => Hub.Safely("подложка", () =>
        {
            percent.Text = $"{e.NewValue:0} %";
            rest.Start();
        });
        Add(Group([
            Row("Подложка", "0 % — только буквы с обводкой", Ui.Row(4, plate, percent)),
            Choose("size", "Буквы", null, true, ("15", "Мелкие"), ("18", "Обычные"), ("22", "Крупные")),
        ]));
        var reset = Ui.Push("Вернуть исходные", () => Set("bubble_look", null, draw: true, said: "Облачка снова как вначале"));
        reset.Margin = new Thickness(0, 8, 0, 0);
        Add(reset);
    }

    /// <summary>Чего не хватает для живого текста. <c>null</c> — всё есть.</summary>
    public static FrameworkElement? LiveModel(Action act)
    {
        if (Hub.State?["live_lacks"] is not { } lacks || lacks.Num("mb") <= 0)
        {
            return null;
        }

        if (Hub.Work?["fetch"].List("ids").Any() == true)
        {
            return Ui.Text("Скачиваю модель. Текст появится сам, когда она скачается.", color: "text2");
        }

        var get = Ui.Push("Скачать", async () =>
        {
            try
            {
                await Api.Ask("fetch", ("ids", lacks["ids"]!.DeepClone()));
                await Hub.Refresh();
                act();
            }
            catch (RecoException e)
            {
                Hub.Fault("модель живого текста", e);
            }
        }, Glyph.Download);
        return Ui.Column(8, Ui.Text($"Нужна модель GigaAM v4, {lacks.Num("mb"):0} МБ.", color: "caution"), get.With(b => b.HorizontalAlignment = HorizontalAlignment.Left));
    }
}
