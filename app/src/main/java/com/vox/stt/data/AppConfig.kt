package com.vox.stt.data

/**
 * Central public release configuration.
 * Keep secrets (keystore passwords, personal API keys) out of this file.
 */
object AppConfig {
    const val GITHUB_REPO = "sillvrman/yaz"
    const val GITHUB_URL = "https://github.com/$GITHUB_REPO"
    const val GITHUB_RELEASES_API = "https://api.github.com/repos/$GITHUB_REPO/releases/latest"

    /**
     * Optional Telegram channel URL shown in Settings → About when non-blank.
     * Example: "https://t.me/your_channel"
     */
    const val TELEGRAM_CHANNEL_URL = "https://t.me/smartainewss"

    /**
     * Aptabase App Key (e.g. "A-EU-xxxxxxxx" or "A-US-xxxxxxxx").
     * Leave blank to disable telemetry completely until you create a free project at aptabase.com.
     */
    const val APTABASE_APP_KEY = "A-US-6038916716"
}
