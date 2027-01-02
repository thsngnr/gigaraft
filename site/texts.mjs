// Every claim here was tried or measured. No number without a test behind it.
export const texts = {
  en: {
    home: '/', privacy: '/privacy', other: 'Türkçe', shots: 'en-US',
    lost: 'This page does not exist', lostText: 'The address may be mistyped, or the page has moved.', lostBack: 'Go to the home page',
    title: 'Gigaraft: download manager for large AI models on Windows',
    about: 'A free, open source download manager for Windows 11. Finishes large AI models on a bad connection, checks them and opens them in LM Studio, Ollama or ComfyUI.',
    skip: 'Skip to the content', navCode: 'Source code', navPrivacy: 'Privacy',
    h1: 'Large AI models, downloaded to the end',
    lead: 'The connection drops, the power goes out, the computer restarts. Gigaraft goes on from where it stopped, then checks the file. Free, for Windows 11.',
    code: 'See it on GitHub', soon: 'Coming to the Microsoft Store',
    shot1: 'The Downloads page: one model at 43 percent, another finished and verified',
    resume: 'A stop costs you seconds, not the download',
    resumeLead: 'Progress is saved every second, and only after the data is on the disk. In our test, Gigaraft was killed after 75 seconds of downloading. It had to fetch 0.12 MB again.',
    m1: ['Downloading', '9.4 of 15.7 GB'], m2: ['Power cut', 'stopped at 9.4 GB'], m3: ['Started again', 'goes on from 9.4 GB'],
    note: 'This needs a site that allows downloads to continue. Hugging Face and ModelScope do.',
    find: 'Know if it fits before you download',
    findList: ['Search Hugging Face and ModelScope, or see what came out in the last 30 days.', 'Each text model shows an estimate for your own graphics card: fits, may be slow, or not enough memory.', 'The sizes of one model stand side by side, with a word on what each one is good for.'],
    shot2: 'The Discover page: new models with their sizes and whether they fit the card',
    use: 'From download to first answer',
    useList: ['Hands the model to LM Studio, Ollama or ComfyUI. On the same disk it takes no extra space.', 'Explains, for each model, which program opens it and where to click.', 'Checks every file against the hash the site publishes, and repairs damaged models without starting over.'],
    shot3: 'A model page with five sizes, the one in the middle range already chosen',
    rest: 'And the everyday things',
    restList: [['Queue and hours', 'Choose how many files download at once, and at which hours.'], ['Speed limit', 'Leave some of the connection for everyone else.'], ['Then turn off', 'Turns the computer off after the last download. You get a minute to stop it.'], ['Works without the window', 'Close it and downloads go on. An icon by the clock shows the state.'], ['Models that require signing in', 'Sign in to Hugging Face in your browser. Gigaraft never sees your password.'], ['Models you already have', 'Finds them on your PC and compares them with the originals. Nothing is moved or deleted.'], ['Graphics card', 'Load, memory, temperature and power while a model is running.']],
    not: 'What it does not do',
    notText: 'It does not download from video sites, does not bypass copy protection and does not support torrents.',
    priv: 'No account, no ads, no tracking',
    privText: 'Gigaraft talks to the sites you download from or search on, and fetches a signed list of new models from us. We do not see your downloads.', privMore: 'Read the privacy policy',
    support: 'Support the project', mail: 'Write to us',
    legal: 'Free software under the GPL-3.0 license. The models do not belong to Gigaraft, and each has its own license. Gigaraft is not affiliated with Hugging Face, ModelScope, LM Studio, Ollama or ComfyUI.',
    privTitle: 'Gigaraft privacy policy',
    privBody: `<p>Gigaraft has no account, no advertising and no usage statistics. Its developer does not receive your downloads, searches or files.</p>
<h2>What stays on your computer</h2><p>Your download list with its links, the record of your models, your settings, and a record of the last unexpected error. A link can contain an access key if the site put one there. If you sign in to Hugging Face, in the browser or with an access token, the sign-in is kept in the Windows Credential Manager.</p>
<h2>What Gigaraft contacts</h2><ul><li>The site of each file that you download.</li><li>huggingface.co, when you open, search, download or check a model there. If you let Gigaraft look for models on your computer, it sends the names of your model files and of the repositories they may come from, without your sign-in. Folder names and the contents of files are not sent. Your sign-in is sent only to huggingface.co, and only for models that require it.</li><li>modelscope.cn, only when you search or download there, or ask for another source.</li><li>models.gigaraft.com, for the signed list of new models. No information about you is added to this request. It is hosted by Cloudflare.</li><li>github.com, in your browser, only when you choose Support in the settings.</li></ul>
<p>As with any website, these servers see your IP address and the name and version of the program. Their own privacy policies apply.</p>
<h2>The browser extension</h2><p>The extension for Chrome and Edge is optional. It reads the address of a page only when you press its button, and the address of a link only when you choose “Download with Gigaraft”. It passes that link to Gigaraft on your computer, and nowhere else. On a model page it asks huggingface.co for the list of files, without your login. It reads no cookies and no browsing history, stores nothing, and sends nothing to us.</p>
<h2>Deleting it</h2><p>Removing Gigaraft's data folder deletes everything it has stored there. Downloaded files stay until you delete them. You can sign out of Hugging Face in the settings.</p>
<h2>This website</h2><p>It sets no cookies and has no statistics script. It is hosted by Cloudflare, which sees your IP address when you visit.</p>
<h2>Writing to us</h2><p>If you write to us for support, your message and address are used only to answer you: <a href="mailto:support@gigaraft.com">support@gigaraft.com</a></p>`,
  },
  tr: {
    home: '/tr/', privacy: '/tr/gizlilik', other: 'English', shots: 'tr-TR',
    lost: 'Böyle bir sayfa yok', lostText: 'Adres yanlış yazılmış ya da sayfa taşınmış olabilir.', lostBack: 'Ana sayfaya dön',
    title: 'Gigaraft: Windows için büyük yapay zekâ modeli indirme yöneticisi',
    about: 'Windows 11 için ücretsiz, açık kaynak indirme yöneticisi. Büyük yapay zekâ modellerini kötü internette bile bitirir, denetler, LM Studio, Ollama veya ComfyUI ile açar.',
    skip: 'İçeriğe geç', navCode: 'Kaynak kod', navPrivacy: 'Gizlilik',
    h1: 'Büyük yapay zekâ modelleri, sonuna kadar iner',
    lead: 'Bağlantı kopar, elektrik gider, bilgisayar yeniden başlar. Gigaraft kaldığı yerden sürdürür, sonra dosyayı denetler. Windows 11 için, ücretsiz.',
    code: "GitHub'da inceleyin", soon: "Yakında Microsoft Store'da",
    shot1: 'İndirmeler sayfası: bir model yüzde 42 indi, öbürü bitti ve sağlam',
    resume: 'Kesinti size saniyeler kaybettirir, indirmeyi değil',
    resumeLead: 'İlerleme her saniye, ancak veri diske yazıldıktan sonra kaydedilir. Denememizde Gigaraft 75 saniye indirdikten sonra zorla kapatıldı. Yeniden indirdiği miktar 0,12 MB oldu.',
    m1: ['İniyor', '9,4 / 15,7 GB'], m2: ['Elektrik kesildi', '9,4 GB’ta durdu'], m3: ['Yeniden açıldı', '9,4 GB’tan sürüyor'],
    note: 'Bunun için sitenin indirmeyi sürdürmeye izin vermesi gerekir. Hugging Face ve ModelScope izin veriyor.',
    find: 'Sığıp sığmayacağını indirmeden görün',
    findList: ['Hugging Face ve ModelScope’ta arayın veya son 30 günde çıkanlara bakın.', 'Metin modellerinde kendi ekran kartınız için bir tahmin görürsünüz: sığar, yavaş olabilir veya belleğe sığmaz.', 'Bir modelin boyutları yan yana durur, her birinin neye uygun olduğu yazar.'],
    shot2: 'Keşfet sayfası: yeni modeller, boyutları ve karta sığıp sığmadıkları',
    use: 'İndirmeden ilk yanıta',
    useList: ['Modeli LM Studio, Ollama veya ComfyUI’ye verir. Aynı diskte ek yer kaplamaz.', 'Her modelin hangi programla açıldığını ve nereye tıklanacağını anlatır.', 'Her dosyayı sitenin yayımladığı özetle karşılaştırır, bozulan modeli baştan indirmeden onarır.'],
    shot3: 'Beş boyutu olan bir model sayfası, dengeli olan hazır seçili',
    rest: 'Günlük işler de düşünüldü',
    restList: [['Kuyruk ve saatler', 'Aynı anda kaç dosya ineceğini ve hangi saatlerde ineceğini seçin.'], ['Hız sınırı', 'İnternetin bir kısmı evdekilere kalsın.'], ['Bitince kapat', 'Son indirmeden sonra bilgisayarı kapatır. Vazgeçmek için bir dakikanız olur.'], ['Pencere kapalıyken de çalışır', 'Pencereyi kapatın, indirme sürer. Saatin yanındaki simge durumu gösterir.'], ['Giriş isteyen modeller', 'Hugging Face’e tarayıcınızda giriş yaparsınız. Gigaraft parolanızı hiç görmez.'], ['Zaten sizde olan modeller', 'Bilgisayarınızda bulur ve asıllarıyla karşılaştırır. Hiçbir şey taşınmaz veya silinmez.'], ['Ekran kartı', 'Model çalışırken yük, bellek, sıcaklık ve güç.']],
    not: 'Neleri yapmaz',
    notText: 'Video sitelerinden indirmez, kopya korumasını aşmaz, torrent desteklemez.',
    priv: 'Hesap yok, reklam yok, izleme yok',
    privText: 'Gigaraft yalnızca indirdiğiniz ve arama yaptığınız sitelere bağlanır, bir de bizden yeni modellerin imzalı listesini alır. Ne indirdiğinizi görmeyiz.', privMore: 'Gizlilik metnini okuyun',
    support: 'Destek olun', mail: 'Bize yazın',
    legal: 'GPL-3.0 lisanslı özgür yazılımdır. Modeller Gigaraft’a ait değildir, her birinin kendi lisansı vardır. Gigaraft’ın Hugging Face, ModelScope, LM Studio, Ollama veya ComfyUI ile bağlantısı yoktur.',
    privTitle: 'Gigaraft gizlilik metni',
    privBody: `<p>Gigaraft’ta hesap, reklam ve kullanım istatistiği yoktur. Geliştiricisi indirmelerinizi, aramalarınızı veya dosyalarınızı almaz.</p>
<h2>Bilgisayarınızda kalanlar</h2><p>Bağlantılarıyla birlikte indirme listeniz, modellerinizin kaydı, ayarlarınız ve beklenmeyen son hatanın kaydı. Site bağlantıya bir erişim anahtarı koyduysa o da bağlantının içindedir. Hugging Face’e tarayıcıyla veya anahtarla giriş yaparsanız giriş bilgisi Windows Kimlik Bilgisi Yöneticisi’nde saklanır.</p>
<h2>Gigaraft’ın bağlandığı yerler</h2><ul><li>İndirdiğiniz her dosyanın sitesi.</li><li>huggingface.co: orada bir model açtığınızda, aradığınızda, indirdiğinizde veya denetlediğinizde. Bilgisayarınızdaki modelleri aratırsanız model dosyalarınızın ve gelmiş olabilecekleri depoların adları, giriş bilginiz olmadan gönderilir. Klasör adları ve dosyaların içeriği gönderilmez. Giriş bilginiz yalnızca huggingface.co adresine ve yalnızca giriş isteyen modellerde gönderilir.</li><li>modelscope.cn: yalnızca orada arama veya indirme yaptığınızda ya da başka kaynak istediğinizde.</li><li>models.gigaraft.com: yeni modellerin imzalı listesi için. Bu isteğe sizinle ilgili bilgi eklenmez. Cloudflare’de barındırılır.</li><li>github.com: yalnızca ayarlarda “Destek ol” düğmesini seçtiğinizde, tarayıcınızda.</li></ul>
<p>Her sitede olduğu gibi bu sunucular IP adresinizi, programın adını ve sürümünü görür. Kendi gizlilik metinleri geçerlidir.</p>
<h2>Tarayıcı eklentisi</h2><p>Chrome ve Edge eklentisi isteğe bağlıdır. Sayfanın adresini yalnızca düğmesine bastığınızda, bir bağlantının adresini yalnızca “Gigaraft ile indir”i seçtiğinizde okur. Bu bağlantıyı bilgisayarınızdaki Gigaraft’a iletir, başka yere göndermez. Model sayfasında dosya listesini oturumunuzu kullanmadan huggingface.co’dan ister. Çerezleri ve gezinme geçmişini okumaz, hiçbir bilgi saklamaz ve bize hiçbir şey göndermez.</p>
<h2>Silme</h2><p>Gigaraft’ın veri klasörünü silmek orada saklanan her şeyi siler. İnen dosyalar siz silene kadar kalır. Hugging Face’ten ayarlardan çıkış yapabilirsiniz.</p>
<h2>Bu site</h2><p>Çerez kullanmaz, istatistik betiği yoktur. Cloudflare’de barındırılır, ziyaretinizde IP adresinizi Cloudflare görür.</p>
<h2>Bize yazmak</h2><p>Destek için yazarsanız iletiniz ve adresiniz yalnızca size yanıt vermek için kullanılır: <a href="mailto:support@gigaraft.com">support@gigaraft.com</a></p>`,
  },
};
