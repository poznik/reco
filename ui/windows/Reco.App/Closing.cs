using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Reco.App;

/// <summary>Созвон закончился, запись ждёт тишины. Отсчёт один на панель и на окно.</summary>
public sealed class Closing
{
    private readonly TextBlock words = Ui.Text("", color: "text2", wrap: false);
    private readonly Border fill = new() { CornerRadius = new CornerRadius(1.5), Background = Paint.Of("text2"), HorizontalAlignment = HorizontalAlignment.Left, Width = 0 };
    private readonly Border bar;
    private double part;

    /// <summary>Высотой с две дорожки, на месте которых стоит: панель не прыгает.</summary>
    public StackPanel View { get; }

    public Closing()
    {
        bar = new Border { Height = 3, CornerRadius = new CornerRadius(1.5), Background = Paint.Of("track"), Child = fill, Margin = new Thickness(0, 5, 0, 2) };
        // пока отсчёт не на экране, ширины у полоски ещё нет
        bar.SizeChanged += (_, _) => Fill();
        View = Ui.Column(0, Ui.Text("Созвон закончился", bold: true, wrap: false), words, bar);
    }

    public static bool On(JsonNode? call) => call?["closing"] is JsonObject;

    /// <summary>Сколько осталось, «14 с».</summary>
    public static string Left(JsonNode? call) => $"{call?["closing"].Num("left") ?? 0:0} с";

    public void Tick(JsonNode? call)
    {
        if (!On(call))
        {
            return;
        }

        var text = $"Закрою запись через {Left(call)}";
        if (words.Text != text)
        {
            words.Text = text;
        }

        part = Math.Clamp(call!["closing"].Num("part"), 0, 1);
        Fill();
    }

    private void Fill() => fill.Width = bar.ActualWidth * part;
}
