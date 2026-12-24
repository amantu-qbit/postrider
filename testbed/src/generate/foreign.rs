//! Mail in other languages, in the character sets that were and are used for them.

use super::mime::{Part, Transfer, encoded_words, header};
use super::people::Person;
use super::rng::Rng;
use crate::time;

struct Language {
    /// The first ones are the most likely.
    charsets: &'static [&'static str],
    name: &'static str,
    subject: &'static str,
    text: &'static str,
    /// Written from right to left.
    rtl: bool,
}

const fn language(
    charsets: &'static [&'static str],
    name: &'static str,
    subject: &'static str,
    text: &'static str,
) -> Language {
    Language {
        charsets,
        name,
        subject,
        text,
        rtl: false,
    }
}

const LANGUAGES: &[Language] = &[
    language(
        &["UTF-8", "ISO-8859-1", "windows-1252", "ISO-8859-15"],
        "Jürgen Weiß",
        "Grüße aus Köln und eine Frage zur Übernachtung",
        "Hallo zusammen,\n\nwir kommen am Donnerstag gegen 18 Uhr an. Könnt ihr uns ein Zimmer für zwei Nächte reservieren? Frühstück brauchen wir nicht, der Bäcker an der Ecke ist unschlagbar.\n\nÜbrigens: Der Schlüssel für die Gartentür hängt jetzt neben dem Kühlschrank.\n\nSchöne Grüße\nJürgen",
    ),
    language(
        &["UTF-8", "ISO-8859-15", "windows-1252"],
        "Hélène Lefèvre",
        "Déjeuner de mercredi : où êtes-vous ?",
        "Bonjour à tous,\n\nle déjeuner de mercredi est déplacé à jeudi, même heure. Merci de me dire si vous êtes là, pour que je réserve une table assez grande.\n\nLe menu coûte 18 € et il y a un plat végétarien. N'oubliez pas vos œuvres pour le cœur de l'exposition !\n\nÀ bientôt,\nHélène",
    ),
    language(
        &["UTF-8", "ISO-8859-1"],
        "Begoña Núñez",
        "¿Quedamos mañana? Reunión de vecinos",
        "Hola:\n\n¿Podemos quedar mañana a las cinco en vez de a las cuatro? El fontanero viene por la mañana y no sé cuánto tardará.\n\nEl año pasado la reunión duró tres horas. ¡Esta vez traeré café!\n\nUn abrazo,\nBegoña",
    ),
    language(
        &["UTF-8", "ISO-8859-1", "windows-1252"],
        "João Simões",
        "Informações sobre a excursão de sábado",
        "Olá,\n\na excursão de sábado começa às nove em frente à estação. Tragam água, um lanche e sapatos confortáveis. Se chover, vamos ao museu.\n\nQuem não puder ir, avise até sexta-feira, por favor.\n\nAté já,\nJoão",
    ),
    language(
        &["UTF-8", "ISO-8859-2", "windows-1250"],
        "Łucja Dąbrowska",
        "Zażółć gęślą jaźń, czyli próba polskich znaków",
        "Cześć,\n\nprzesyłam zdjęcia z wycieczki. Najładniejsze jest to z łódką, choć wszyscy mrużą oczy od słońca. Możesz wydrukować je dla babci?\n\nW przyszłym tygodniu będę w Łodzi, więc może się spotkamy?\n\nPozdrawiam\nŁucja",
    ),
    language(
        &["UTF-8", "windows-1250", "ISO-8859-2"],
        "Bořivoj Křížek",
        "Příliš žluťoučký kůň úpěl ďábelské ódy",
        "Ahoj,\n\nschůzka se přesouvá na čtvrtek v deset hodin. Přineste prosím své poznámky a něco k jídlu, bude to trvat déle než obvykle.\n\nKlíče od kanceláře jsou u vrátného.\n\nS pozdravem\nBořivoj",
    ),
    language(
        &["UTF-8", "ISO-8859-2"],
        "Győző Tűzkő",
        "Árvíztűrő tükörfúrógép és egyéb meglepetések",
        "Sziasztok!\n\nA hétvégén nálunk lesz a kerti ünnepség. Kérlek, írjátok meg, hányan jöttök, és ki hoz süteményt.\n\nHa esik az eső, a nagyszobában terítünk.\n\nÜdvözlettel:\nGyőző",
    ),
    language(
        &["UTF-8", "ISO-8859-16"],
        "Ștefan Țărnă",
        "Întâlnirea de săptămâna viitoare",
        "Bună ziua,\n\nîntâlnirea de săptămâna viitoare începe la ora zece. Vă rog să îmi spuneți dacă puteți veni și dacă aveți nevoie de cazare.\n\nCu stimă,\nȘtefan",
    ),
    language(
        &["UTF-8", "ISO-8859-1"],
        "Åsa Sjöström",
        "Kräftskiva på lördag, kom när du vill",
        "Hej!\n\nVi ses på lördag vid sjön. Ta med badkläder, även om vattnet är kallt. Jag lagar mat och Örjan spelar dragspel, tyvärr.\n\nHälsningar\nÅsa",
    ),
    language(
        &["UTF-8", "ISO-8859-9", "windows-1254"],
        "Çağrı Işık",
        "Toplantı günü değişti: Perşembe öğleden sonra",
        "Merhaba,\n\ntoplantıyı perşembe gününe aldık, saat on dörtte başlıyoruz. Geçen haftaki notları okursanız iyi olur.\n\nÇay ve börek benden. İyi çalışmalar!\n\nÇağrı",
    ),
    language(
        &["UTF-8", "windows-1257", "ISO-8859-13"],
        "Živilė Žukauskaitė",
        "Šeštadienio išvyka prie ežero",
        "Labas,\n\nšeštadienį važiuojame prie ežero. Susitinkame devintą valandą prie stoties. Pasiimk šiltą megztinį, vakare bus vėsu.\n\nIki!\nŽivilė",
    ),
    language(
        &["UTF-8", "ISO-8859-3"],
        "Ĝojo Ŝtonĉjo",
        "Ĉu vi venos al la kunveno ĵaŭde?",
        "Saluton,\n\nĉu vi venos al la kunveno ĵaŭde? Ni parolos pri la nova libro, kaj poste ni trinkos teon en la ĝardeno.\n\nĜis!\nĜojo",
    ),
    language(
        &["KOI8-R", "windows-1251", "UTF-8", "ISO-8859-5", "IBM866"],
        "Ольга Соколова",
        "Встреча в четверг: повестка дня",
        "Добрый день!\n\nНапоминаю, что встреча перенесена на четверг, на одиннадцать часов. Пожалуйста, пришлите свои замечания к отчёту до среды.\n\nПропуск для гостей можно получить на входе, нужен только паспорт.\n\nС уважением,\nОльга Соколова",
    ),
    language(
        &["windows-1251", "KOI8-U", "UTF-8"],
        "Їжак Ґанок",
        "Щодо поїздки до Львова наступного тижня",
        "Вітаю!\n\nКвитки вже куплено, виїжджаємо у п'ятницю о сьомій ранку. Готель недалеко від площі, є сніданок.\n\nВізьми теплу куртку: обіцяють сніг.\n\nГарного дня!",
    ),
    language(
        &["UTF-8", "ISO-8859-7", "windows-1253"],
        "Ελένη Παπαδοπούλου",
        "Πρόσκληση για το Σάββατο το βράδυ",
        "Αγαπητοί φίλοι,\n\nσας περιμένουμε το Σάββατο στις οκτώ. Θα έχουμε μουσική, καλό φαγητό και τη γιαγιά που θέλει να σας γνωρίσει όλους.\n\nΑν αργήσετε, η πόρτα θα είναι ανοιχτή.\n\nΜε αγάπη,\nΕλένη",
    ),
    Language {
        rtl: true,
        ..language(
            &["UTF-8", "windows-1255", "ISO-8859-8-I"],
            "נועה לוי",
            "תזכורת: ארוחת ערב ביום שישי",
            "שלום לכולם,\n\nארוחת הערב תתחיל ביום שישי בשעה 19:30. נא להודיע לי עד יום רביעי כמה אנשים מגיעים.\n\nאם מישהו יכול להביא סלט, זה יהיה נהדר. הכתובת: רחוב הגפן 12, קומה 3.\n\nלהתראות,\nנועה",
        )
    },
    Language {
        rtl: true,
        ..language(
            &["UTF-8", "windows-1256", "ISO-8859-6"],
            "ليلى حداد",
            "موعد الاجتماع القادم يوم الخميس",
            "مرحبا بالجميع،\n\nسيكون الاجتماع القادم يوم الخميس في الساعة 10:30 في القاعة الكبيرة. يرجى قراءة التقرير (12 صفحة) قبل الموعد.\n\nالقهوة علينا، والأسئلة عليكم.\n\nمع أطيب التحيات،\nليلى",
        )
    },
    Language {
        rtl: true,
        ..language(
            &["UTF-8"],
            "شیرین رستمی",
            "دعوت به شب شعر – پنج‌شنبه",
            "سلام دوستان،\n\nشب شعر این ماه پنج‌شنبه ساعت ۷ برگزار می‌شود. اگر شعری دارید که دوست دارید بخوانید، تا چهارشنبه برایم بفرستید.\n\nچای و شیرینی هم داریم.\n\nبا مهر،\nشیرین",
        )
    },
    language(
        &["UTF-8"],
        "अनिता शर्मा",
        "रविवार को पिकनिक – कृपया जवाब दें",
        "नमस्ते,\n\nरविवार को हम सब नदी के किनारे पिकनिक पर जा रहे हैं। कृपया बताइए कि आपके साथ कितने लोग आएँगे।\n\nखाना हम लाएँगे, आप बस अच्छा मूड लाइए।\n\nधन्यवाद,\nअनिता",
    ),
    language(
        &["UTF-8", "TIS-620", "windows-874"],
        "สมชาย ใจดี",
        "นัดประชุมวันพฤหัสบดีเวลาสิบโมง",
        "สวัสดีครับ\n\nขอเลื่อนการประชุมเป็นวันพฤหัสบดีเวลาสิบโมงเช้า กรุณาอ่านเอกสารก่อนเข้าประชุมด้วยนะครับ\n\nมีกาแฟและขนมเตรียมไว้ให้\n\nขอบคุณครับ\nสมชาย",
    ),
    language(
        &["UTF-8"],
        "Nguyễn Thị Ánh",
        "Mời cả nhà ăn tối thứ Bảy này",
        "Chào mọi người,\n\ntối thứ Bảy này mời cả nhà đến ăn phở. Bắt đầu lúc 18 giờ, ai đến sớm thì phụ một tay nhé.\n\nĐịa chỉ vẫn như cũ, nhớ gửi xe ở sân sau.\n\nThân mến,\nÁnh",
    ),
    language(
        &["GB2312", "GBK", "UTF-8", "GB18030"],
        "王小明",
        "关于下周会议的安排",
        "大家好：\n\n下周的会议改到星期四上午十点，地点在二楼的大会议室。请提前看一下附件里的报告，有问题可以直接回复这封邮件。\n\n会后一起吃午饭，想吃什么请告诉我。\n\n谢谢！\n小明",
    ),
    language(
        &["Big5", "UTF-8"],
        "陳美玲",
        "週末聚餐的時間與地點",
        "各位朋友：\n\n這個星期六晚上六點半在車站旁邊的餐廳見面，我已經訂好位子了。如果不能來，請在星期五以前告訴我。\n\n記得帶雨傘，聽說會下雨。\n\n美玲",
    ),
    language(
        &["ISO-2022-JP", "UTF-8", "Shift_JIS", "EUC-JP"],
        "山田 花子",
        "【ご案内】来週の打ち合わせについて",
        "お世話になっております。山田です。\n\n来週の打ち合わせは木曜日の午前十時からに変更になりました。場所は三階の会議室です。資料を事前にご確認いただけますと幸いです。\n\nご不明な点がございましたら、お気軽にご連絡ください。\n\nよろしくお願いいたします。\n山田 花子",
    ),
    language(
        &["EUC-KR", "UTF-8", "ks_c_5601-1987"],
        "김민준",
        "다음 주 회의 일정 안내",
        "안녕하세요,\n\n다음 주 회의가 목요일 오전 10시로 변경되었습니다. 첨부한 보고서를 미리 읽어 주시기 바랍니다.\n\n회의가 끝난 후에 같이 점심을 먹을 예정입니다.\n\n감사합니다.\n김민준 드림",
    ),
    language(
        &["UTF-8"],
        "ნინო ბერიძე",
        "შეხვედრა ხუთშაბათს",
        "გამარჯობა,\n\nშეხვედრა ხუთშაბათს ათ საათზე დაიწყება. გთხოვთ, წინასწარ წაიკითხოთ დოკუმენტი.\n\nმადლობა,\nნინო",
    ),
    language(
        &["UTF-8"],
        "Zoe 🌻",
        "🎉🎂 Party! 👩‍👩‍👧‍👦 + 🐕 welcome 🇵🇹",
        "Hiii 👋\n\nit is happening: 🎂 on Saturday, 🕖 at my place! Bring 🥗 or 🍰 or just yourselves ❤️\n\nWho is in? 🙋🏽‍♀️🙋🏻‍♂️\n\n👉 Vote: 1️⃣ garden 2️⃣ balcony\n\n(╯°□°)╯︵ ┻━┻ if it rains",
    ),
];

/// A message in another language, together with what a reader has to see.
#[derive(Debug, Clone)]
pub struct Foreign {
    /// The character set as it is declared.
    pub charset: String,
    /// The whole message.
    pub raw: Vec<u8>,
    /// The name of the sender.
    pub name: String,
    /// The subject after decoding.
    pub subject: String,
    /// The text after decoding, with `\n` as line end.
    pub text: String,
}

/// Every language in every character set and encoding this generator knows, more than a hundred
/// messages. Good to check a parser: what it finds has to be equal to the text given here.
pub fn foreign() -> Vec<Foreign> {
    let mut all = Vec::new();
    let mut rng = Rng::new(7, &[]);
    let to = Person::contact(7, 1);
    for language in LANGUAGES {
        for charset in language.charsets {
            for transfer in [Transfer::QuotedPrintable, Transfer::Base64, Transfer::Plain] {
                all.push(write(
                    language,
                    charset,
                    transfer,
                    &to,
                    1_700_000_000,
                    &mut rng,
                ));
            }
        }
    }
    all
}

/// Some message in another language.
pub(super) fn letter(to: &Person, date: i64, rng: &mut Rng) -> Vec<u8> {
    let language = rng.pick(LANGUAGES);
    // Unicode is winning, slowly.
    let charset = if rng.chance(0.5) {
        language.charsets[0]
    } else {
        *rng.pick(language.charsets)
    };
    let transfer = match rng.below(4) {
        0 => Transfer::Plain,
        1 => Transfer::Base64,
        _ => Transfer::QuotedPrintable,
    };
    write(language, charset, transfer, to, date, rng).raw
}

fn write(
    language: &Language,
    charset: &str,
    transfer: Transfer,
    to: &Person,
    date: i64,
    rng: &mut Rng,
) -> Foreign {
    // The only one that is made for seven bits.
    let transfer = if charset == "ISO-2022-JP" {
        Transfer::Plain
    } else {
        transfer
    };
    let base64 = transfer == Transfer::Base64 || charset == "ISO-2022-JP";
    let words = |text: &str| encoded_words(text, charset, base64);
    let domain = "mail.example.net";
    let mut head = Vec::new();
    super::clients::trace(&mut head, rng, domain, &to.address, date);
    header(
        &mut head,
        "Message-ID",
        &format!("<{}@{domain}>", rng.token(24)),
    );
    header(&mut head, "Date", &time::rfc5322(date, 0));
    header(
        &mut head,
        "From",
        &format!("{} <{}@{domain}>", words(language.name), rng.hex(8)),
    );
    header(&mut head, "To", &to.mailbox());
    header(&mut head, "Subject", &words(language.subject));
    header(&mut head, "MIME-Version", "1.0");
    let plain = Part::text("plain", language.text, charset, transfer);
    // 8bit text and Japanese mail are usually without HTML.
    let part = if transfer == Transfer::Plain {
        plain
    } else {
        let direction = if language.rtl { " dir=\"rtl\"" } else { "" };
        let paragraphs: Vec<String> = language
            .text
            .split("\n\n")
            .map(|p| format!("<p>{}</p>", super::mime::escape(p).replace('\n', "<br>\n")))
            .collect();
        let html = format!(
            "<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset={charset}\"></head><body{direction}>{}</body></html>\n",
            paragraphs.join("\n")
        );
        let html = Part::text("html", &html, charset, transfer);
        Part::multipart("alternative", &format!("=_{}", rng.hex(30)), &[plain, html])
    };
    Foreign {
        charset: charset.to_owned(),
        raw: part.finish(head),
        name: language.name.to_owned(),
        subject: language.subject.to_owned(),
        text: language.text.to_owned(),
    }
}
