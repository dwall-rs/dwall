import type { RawDictionary } from ".";

export const dict: RawDictionary = {
  common: {
    loading: "読み込み中",
    operationFailed: "操作に失敗しました",
    cancel: "キャンセル",
    done: "完了",
    close: "閉じる",
  },

  app: {
    tagline: "太陽で動く壁紙",
    mode: {
      fixed: "固定",
      random: "ランダム",
      fixedHint: "ディスプレイごとに1つのテーマを、太陽位置に合わせて。",
      randomHint: "毎日すべてのディスプレイに1つのテーマを。",
    },
    engine: {
      start: "エンジンを起動",
      stop: "エンジンを停止",
      runningShort: "エンジン実行中",
      stoppedShort: "エンジン停止中",
      confirmTitle: "エンジンを停止しますか？",
      confirmBody:
        "壁紙はそのままですが、Dwall は新しい太陽位置の照合を停止します。保存されたテーマの選択はクリアされます。再開するにはテーマを選んで適用してください。",
      confirmAction: "エンジンを停止",
      openLocationSettings: "位置情報の設定を開く",
      liveMode: "適用中 · {{ mode }}",
      altitude: "高度",
      azimuth: "方位",
    },
    appearance: {
      light: "ライト",
      dark: "ダーク",
      system: "システム",
      title: "外観",
    },
  },

  nav: {
    wallpaper: "壁紙",
    themes: "テーマ",
    displays: "ディスプレイ",
    settings: "設定",
  },

  workspace: {
    subtitle:
      "太陽がいま選んでいるフレームを確認して、デスクトップに送ります。",
    editing: "編集中",
    scope: "範囲",
    allDisplays: "すべてのディスプレイ",
    liveOn: "{{ name }} に適用中",
    livePreview: "適用中：{{live}} · プレビュー：{{preview}}",
    readyPreview: "設定済み：{{live}} · プレビュー：{{preview}}",
    readyOn: "{{ name }} に設定済み · エンジン停止中",
    previewOnly: "プレビューのみ · 未適用",
    changeTheme: "テーマを選択",
    manageDisplays: "ディスプレイ",
    frameOf: "{{ current }} / {{ total }}",
    previousFrame: "前のフレーム",
    nextFrame: "次のフレーム",
    fullSize: "拡大表示",
    frames: "フレーム",
    frameCount: { one: "{{ n }} フレーム", other: "{{ n }} フレーム" },
    theme: "テーマ",
    randomSubtitle:
      "毎日プールから1つのテーマを選び、すべてのディスプレイに適用します。",
    editPool: "プールを編集",
    today: "今日のテーマ",
    daily: "毎日",
    pool: "毎日のプール",
    poolPreview: "プールのプレビュー",
    noThemeYet: "まだテーマが選ばれていません",
    randomInactive:
      "毎日ランダムはまだ有効ではありません。プールを保存すると有効になります。",
    randomStopped:
      "毎日ランダムの設定は保存されていますが、エンジンが停止しています。サイドバーからエンジンを起動すると適用されます。",
    noThemeDesc: "毎日のプールにテーマを追加すると、エンジンが選べます。",
  },

  themes: {
    subtitle: "壁紙をインストールし、各ディスプレイに表示するものを選びます。",
    filterAll: "すべて",
    filterInstalled: "インストール済み",
    filterDownload: "ダウンロード",
    count: { one: "{{ n }} 個のテーマ", other: "{{ n }} 個のテーマ" },
    choosingFor: "{{ name }} 用に選択中",
    applied: "適用済み",
    selected: "選択中",
    installed: "インストール済み",
    notInstalled: "未インストール",
    inPool: "プール内",
    outPool: "プール外",
    poolSubtitle: "毎日の抽選対象にするテーマにチェックを入れます。",
    poolCount: "{{ selected }} 個選択 · {{ excluded }} 個除外",
    noResults: "「{{ query }}」に一致するテーマはありません。",
    noFilterResults: "このフィルターに一致するテーマはありません。",
    showAll: "すべてのテーマを表示",
    emptyTitle: "テーマがまだありません",
    emptyDesc: "テーマディレクトリにテーマを追加して、再読み込みしてください。",
    preview: "プレビュー",
    applyTo: "{{ name }} に適用",
    savePool: "プールを保存",
    addToPool: "プールに追加",
  },

  displays: {
    subtitle: "各画面に表示するテーマを決めます。",
    unified: "すべてのディスプレイで1つのテーマ",
    unifiedDesc: "オフにするとディスプレイごとに設定できます。",
    individual: "ディスプレイごと",
    currentTheme: "現在のテーマ",
    noTheme: "テーマが選択されていません",
    chooseTheme: "テーマを選択",
    stopHere: "ここで停止",
    applied: "適用済み",
    notApplied: "未適用",
    noMonitors: "ディスプレイが見つかりません",
    noMonitorsDesc:
      "ディスプレイを接続し直して、ウィンドウを再度開いてください。",
    monitorCount: {
      one: "{{ n }} 台のディスプレイ",
      other: "{{ n }} 台のディスプレイ",
    },
    randomNote:
      "毎日ランダムではすべてのディスプレイで1つのテーマを使います。個別設定は固定モードで有効になります。",
    applyAll: "すべてのディスプレイに適用",
    stopAll: "すべてのディスプレイで停止",
  },

  library: {
    search: "テーマを検索…",
    loadFailed: "テーマ一覧を読み込めませんでした",
    reload: "再読み込み",
  },

  scope: {
    allMonitors: "すべてのモニター",
    selectAll: "すべて選択",
    clearAll: "選択を解除",
    randomEmpty:
      "候補プールが空です。エンジンが選べる壁紙がありません。少なくとも1つ残してください。",
    randomDirty: {
      one: "候補プール {{ n }} 件 · {{ excluded }} 件除外 · 未保存",
      other: "候補プール {{ n }} 件 · {{ excluded }} 件除外 · 未保存",
    },
  },

  stage: {
    notInstalled: "このテーマは未インストールか壁紙がありません",
    download: "ダウンロード",
    downloading: "ダウンロード中…",
    cancelDownload: "キャンセル",
    downloadFailed: "ダウンロードに失敗しました：",
    downloadBusy: "別のテーマをダウンロード中です",
    altitude: "高度",
    azimuth: "方位",
    matched: "現在一致",
    match: "一致",
    sunPath: "太陽の軌道",
    location: "位置",
    horizon: "0° 地平線",
    east: "東·90°",
    south: "南·180°",
    west: "西·270°",
  },

  commit: {
    discard: "破棄",
    saving: "保存中…",
  },

  settings: {
    title: "設定",
    subtitle: "エンジン、外観、ファイル、更新。",
    navLabel: "設定セクション",
    saved: "すべて保存済み",
    unsaved: "未保存",
    saveFailed: "保存に失敗",
    loadFailed: "設定を読み込めませんでした",
    retry: "再試行",
    discard: "破棄",
    save: "設定を保存",
    saving: "保存中…",
    leaveTitle: "未保存の設定があります",
    leaveBody:
      "保存されていない設定の変更があります。離れる前に保存するか、破棄してください。",
    leaveStay: "編集を続ける",
    leaveDiscard: "破棄して離れる",
    leaveSave: "保存して離れる",
    restartTitle: "再起動して更新を完了",
    restartBody:
      "更新を完了するには Dwall の再起動が必要です。未保存の設定を保存するか破棄してから続行してください。",

    appearance: {
      title: "外観と言語",
      appearanceLabel: "外観",
      appearanceDesc:
        "ライト、ダーク、またはシステムに従う。システムに従うと自動で切り替わります。",
      titleBar: "タイトルバーを Windows のテーマ色にする",
      titleBarDesc:
        "オフのときは Dwall の背景色でタイトルバーを描画し、ウィンドウと一体化します。色まで合わせられるのは Windows 11 のみで、Windows 10 はライト/ダークの同期までです。",
      contentBorder: "タイトルバーと内容を区切る",
      contentBorderDesc:
        "内容領域の上端に境界線を引き、タイトルバーがウィンドウと同じ色でも見つけやすく、ドラッグしやすくします。",
      languageLabel: "言語",
      languageDesc: "UIの言語。切り替えると即時反映されます。",
    },

    engine: {
      title: "エンジンと太陽角マッチング",
      launchAtStartup: "スタートアップで起動",
      launchAtStartupDesc:
        "バックグラウンドのエンジンのみを起動し、ウィンドウを開かず、メモリをほとんど消費しません。",
      interval: "チェック間隔",
      secondsUnit: "秒",
      intervalDesc:
        "Dwall は次のフレームや明暗のしきい値に達したときに起きて切り替え、確認間隔を丸ごと待つことはありません。ごく短い越境は確認の合間に入り、見逃すことがあります。この値はスリープ復帰・時計の変更・テーマ編集後に再確認するまでの最大待ち時間です。1〜3600 秒、既定は 15 秒。",
      autoCoords: "座標を自動取得",
      autoCoordsDesc:
        "緯度経度は太陽高度の計算に使われます。オフにすると手動で入力できます。",
      positionCache: "位置の更新",
      positionCacheDesc:
        "自動取得した位置は太陽位置の計算に使われます。毎回計算は最も正確、タイマーは位置センサーの読み取りを減らし、起動時のみは動かないマシン向けです。",
      cacheEveryCalculation: "毎回計算",
      cacheInterval: "タイマー",
      cacheStartupOnly: "起動時のみ",
      minutesUnit: "分",
      manualCoords: "手動座標",
      manualCoordsDesc: "緯度 -90~90、経度 -180~180、高度（m）。",
      latitude: "緯度",
      longitude: "経度",
      altitude: "高度",
      save: "保存",
      lockScreen: "ロック画面の壁紙も設定",
      lockScreenDesc: "ロック画面を変更したくない場合はオフにしてください。",
      colorScheme: "システムのライト/ダークを自動で切り替える",
      colorSchemeDesc:
        "時刻ではなく太陽の位置に従います。日の出後はライト、日の入り後はダーク。標準の日の出・日の入りの定義（太陽の上端が地平線に接する瞬間、中心高度 −0.833°）に従って切り替えます。",
      colorSchemePause: "自動切り替えを一時停止",
      colorSchemePauseDesc:
        "1 時間、Dwall はシステムのライト/ダークテーマを変更しません。Windows 側でテーマを切り替えた場合も、Dwall はそれを検知して 1 時間譲ります。",
      pauseRemaining: "あと {{ minutes }} 分で再開します。",
      pauseDetected: "Windows でテーマを切り替えたため、一時停止しています。",
      pauseHour: "1 時間停止",
      resume: "今すぐ再開",
      onBattery: "バッテリー駆動時",
      onBatteryDesc: "バッテリー駆動中に適用する設定です。",
      darkOnBattery: "ダークモードを使用",
      darkOnBatteryDesc:
        "システムをダークに固定します。自動切り替えが必要です。",
      batteryWallpaper: "指定した壁紙を使用",
      batteryWallpaperDesc:
        "すべてのモニターにこの画像を適用し、AC 接続まで太陽位置の計算を停止します。",
      batteryWallpaperChoose: "画像を選択",
    },

    paths: {
      title: "ディレクトリとダウンロード",
      themesDir: "テーマディレクトリ",
      themesDirDesc:
        "ローカルテーマとサムネイルの保存場所。変更すると既存テーマが移動します。",
      selectDir: "ディレクトリを選択",
      openDir: "フォルダを開く",
      customThemesDir: "カスタムテーマ",
      customThemesDirDesc:
        "自分のテーマフォルダをここに置き、設定ウィンドウを開き直すと、ダウンロードなしでライブラリに表示されます。Dwall は更新も削除もしません。",
      network: "ネットワーク",
      networkDesc:
        "テーマのダウンロードやサムネイルの読み込みには GitHub ミラーテンプレートや SOCKS5 プロキシが必要な場合があります。",
      none: "オフ",
      mirror: "ミラー",
      socks5: "SOCKS5",
      mirrorTemplate: "GitHub ミラーテンプレート",
      mirrorDesc:
        "ミラーテンプレートはダウンロードを高速化します。一部地域では GitHub が制限されています。利用可能なテンプレート:",
      viewTemplates: "テンプレート一覧を見る ↗",
      address: "ホスト",
      port: "ポート",
      save: "保存",
    },

    about: {
      title: "このアプリについて",
      tagline: "Dwall · 太陽位置駆動",
      logoAlt: "Dwall ロゴ",
      sourceCode: "ソースコード",
      changelog: "変更履歴",
      changelogSub: "リリースノート",
      whatsNewFor: "{{ version }} の更新内容",
      whatsNew: "更新内容",
      sourceSub: "github.com",
      logDir: "ログディレクトリ",
      logDirSub: "フォルダーを開く",
      checkUpdate: "アップデートを確認",
      checking: "確認中…",
      updateToastTitle: "新しいバージョン {{ version }} があります",
      updateToastHint:
        "「このアプリについて」からダウンロードしてインストールできます。",
      updateToastAction: "開く",
      upToDate: "最新版です",
      available: "{{ version }} に更新できます",
      download: "ダウンロードしてインストール",
      downloading: "ダウンロード中…",
      ready: "再起動して完了",
      failed: "更新に失敗しました",
      retry: "再試行",
    },
  },
};
