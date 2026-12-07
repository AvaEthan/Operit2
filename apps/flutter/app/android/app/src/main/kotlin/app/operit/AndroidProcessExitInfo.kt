package app.operit

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Build
import android.util.Log
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * Records why previous app processes died (native crash, ANR, system kill, …).
 *
 * Android keeps this history in the system server; without reading it at startup a
 * silent death loop leaves no trace in any app-owned log. The snapshot is written to
 * logcat and to files/exit-history.log so it survives into log exports and run-as.
 */
object AndroidProcessExitInfo {
    private const val TAG = "ProcessExitInfo"
    private const val FILE_NAME = "exit-history.log"
    private const val MAX_ENTRIES = 16

    /** Captures the recent exit history once per process start, off the main thread. */
    fun recordRecentExits(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        try {
            val manager = context.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
            val exits = manager.getHistoricalProcessExitReasons(context.packageName, 0, MAX_ENTRIES)
            if (exits.isEmpty()) return
            val text = buildString {
                appendLine("# app.operit process exit history (newest first), captured ${now()}")
                for (info in exits) appendLine(format(info))
            }
            Log.i(TAG, "previous process exits:\n$text")
            File(context.filesDir, FILE_NAME).writeText(text)
        } catch (error: Throwable) {
            Log.w(TAG, "Cannot read historical process exit reasons", error)
        }
    }

    private fun format(info: ApplicationExitInfo): String {
        val time = SimpleDateFormat("yyyy-MM-dd HH:mm:ss.SSS", Locale.US).format(Date(info.timestamp))
        val rssKb = info.rss
        val description = info.description?.replace('\n', ' ') ?: ""
        return "$time pid=${info.pid} process=${info.processName} reason=${reasonName(info.reason)}" +
            " status=${info.status} rssKb=$rssKb importance=${info.importance} desc=$description"
    }

    private fun reasonName(reason: Int): String = when (reason) {
        ApplicationExitInfo.REASON_EXIT_SELF -> "EXIT_SELF"
        ApplicationExitInfo.REASON_SIGNALED -> "SIGNALED"
        ApplicationExitInfo.REASON_LOW_MEMORY -> "LOW_MEMORY"
        ApplicationExitInfo.REASON_CRASH -> "CRASH"
        ApplicationExitInfo.REASON_CRASH_NATIVE -> "CRASH_NATIVE"
        ApplicationExitInfo.REASON_ANR -> "ANR"
        ApplicationExitInfo.REASON_INITIALIZATION_FAILURE -> "INITIALIZATION_FAILURE"
        ApplicationExitInfo.REASON_PERMISSION_CHANGE -> "PERMISSION_CHANGE"
        ApplicationExitInfo.REASON_USER_REQUESTED -> "USER_REQUESTED"
        ApplicationExitInfo.REASON_USER_STOPPED -> "USER_STOPPED"
        ApplicationExitInfo.REASON_DEPENDENCY_DIED -> "DEPENDENCY_DIED"
        ApplicationExitInfo.REASON_OTHER -> "OTHER"
        ApplicationExitInfo.REASON_FREEZER -> "FREEZER"
        ApplicationExitInfo.REASON_PACKAGE_STATE_CHANGE -> "PACKAGE_STATE_CHANGE"
        ApplicationExitInfo.REASON_PACKAGE_UPDATED -> "PACKAGE_UPDATED"
        else -> "UNKNOWN($reason)"
    }

    private fun now(): String =
        SimpleDateFormat("yyyy-MM-dd HH:mm:ss.SSS", Locale.US).format(Date())
}