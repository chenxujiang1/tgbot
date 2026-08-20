import { copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { resolve } from "node:path";

const androidMainPath = resolve("src-tauri/gen/android/app/src/main");
const activityPath = resolve(
  androidMainPath,
  "java/com/teleframe/inbox/MainActivity.kt"
);
const routePersistenceMarker = "// TeleFrame notification route persistence";

let source;
try {
  source = await readFile(activityPath, "utf8");
} catch (error) {
  if (error?.code === "ENOENT") process.exit(0);
  throw error;
}

if (!source.includes(routePersistenceMarker)) {
  const bundleImport = "import android.os.Bundle";
  const activityDeclaration = "class MainActivity : TauriActivity() {";
  if (!source.includes(bundleImport) || !source.includes(activityDeclaration)) {
    throw new Error(`Unsupported generated MainActivity template: ${activityPath}`);
  }

  source = source.replace(bundleImport, `import android.content.Intent\n${bundleImport}`);
  const finalBrace = source.lastIndexOf("}");
  if (finalBrace < 0) throw new Error(`Invalid generated MainActivity: ${activityPath}`);

  const override = `
  ${routePersistenceMarker}
  override fun onNewIntent(intent: Intent) {
    // Tauri's notification plugin emits an event here, but a paused WebView can miss it.
    // Keeping the newest Intent lets Rust consume the route once when the UI resumes.
    setIntent(intent)
    super.onNewIntent(intent)
  }
`;
  source = `${source.slice(0, finalBrace)}${override}${source.slice(finalBrace)}`;
  await writeFile(activityPath, source, "utf8");
}

const packagedDocuments = [
  "LICENSE",
  "PRIVACY.md",
  "THIRD_PARTY_NPM_LICENSES.csv",
  "THIRD_PARTY_RUST_ANDROID_LICENSES.html",
  "THIRD_PARTY_RUST_WINDOWS_LICENSES.html",
];
const licenseAssetsPath = resolve(androidMainPath, "assets/licenses");
await mkdir(licenseAssetsPath, { recursive: true });
for (const document of packagedDocuments) {
  await copyFile(resolve(document), resolve(licenseAssetsPath, document));
}
