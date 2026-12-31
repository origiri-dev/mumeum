# mumeum-properties

ワークスペース全体のアウトライン(分割・タブ・ドロワー・ペイン)と、いま選ばれているペインの情報を出す読み取り専用のビュー。

- 由来: Cettila `features/properties`(commit 21263ed、QML のみ)。アウトラインは `origiri-panes::outline` を使う。
- `src/model.rs` は UI 非依存(5 テスト): `workspace_rows`、`resolve_pane`(グループなら現在のタブ)、`Properties`(対象の追跡)。
- `ui/properties_view.slint` に `PropertiesState` グローバルと `PropertiesView`。`apps/desktop/src/properties.rs` がペイン木から状態を入れる(`relayout_panes` のたびに更新)。

## Cettila との違い

- **ペイン欄は、そのペインの事実(タイトル・ビュー種別・ID・所属グループ)だけ。** Cettila の `paneSerialize()`/`paneRestore()` を使った編集欄と、ビューごとの追加タブ(`panePropertyTabs`)は移していない。Mumeum のビューは状態をグローバルに持ち、そのインターフェースが無い。ビューごとの設定を出したくなったら、そのビューのクレートが自分で `PropertiesState` に足す形を考える。
- 自分自身を対象にしない点は同じ(自分をクリックしても、直前に選んだ別のペインを出し続ける)。

## 未対応

- アウトラインの行をクリックしてそのペインを選ぶ操作(Cettila でも未実装)。
- 実際のマウス操作は未確認(自ウィンドウのスナップショットで、両タブの描画だけ確認した)。
