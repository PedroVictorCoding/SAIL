package dev.sail.app.feature.media

import android.net.Uri
import androidx.media3.common.C
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.BaseDataSource
import androidx.media3.datasource.DataSource
import androidx.media3.datasource.DataSpec
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.session.MediaSession
import androidx.media3.session.MediaSessionService
import dev.sail.app.SailApplication
import dev.sail.app.core.net.SailApi
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import kotlinx.coroutines.*
import kotlinx.coroutines.channels.Channel
import okhttp3.Request
import okhttp3.Response

/** Media3 uses the shared SAIL client for every manifest, segment, range and subtitle. */
@UnstableApi
private class TicketSource(private val api: SailApi) : BaseDataSource(true) {
    private var response: Response? = null
    private var stream: InputStream? = null
    private var uri: Uri? = null
    private var remaining = C.LENGTH_UNSET.toLong()

    override fun getUri() = uri

    override fun open(dataSpec: DataSpec): Long {
        transferInitializing(dataSpec)
        val base = api.url("/") ?: throw IOException("SAIL is unavailable")
        val url = base.resolve(dataSpec.uri.toString()) ?: throw IOException("Invalid playback URL")
        if (
            base.scheme != url.scheme ||
                base.host != url.host ||
                base.port != url.port ||
                !url.encodedPath.startsWith("/api/media/")
        )
            throw IOException("Invalid playback URL")
        val request = Request.Builder().url(url)
        if (dataSpec.position > 0 || dataSpec.length != C.LENGTH_UNSET.toLong()) {
            val end =
                if (dataSpec.length == C.LENGTH_UNSET.toLong()) ""
                else (dataSpec.position + dataSpec.length - 1).toString()
            request.header("Range", "bytes=" + dataSpec.position + "-" + end)
        }
        val received = api.client.newCall(request.build()).execute()
        try {
            if (!received.isSuccessful) throw IOException("Playback request failed")
            val body = received.body ?: throw IOException("Empty playback response")
            val input = body.byteStream()
            var skip = if (received.code == 200) dataSpec.position else 0L
            while (skip > 0) {
                val n = input.skip(skip)
                if (n == 0L) throw EOFException()
                skip -= n
            }
            remaining =
                when {
                    dataSpec.length >= 0 -> dataSpec.length
                    body.contentLength() < 0 -> C.LENGTH_UNSET.toLong()
                    received.code == 200 -> body.contentLength() - dataSpec.position
                    else -> body.contentLength()
                }
            response = received
            stream = input
            uri = dataSpec.uri
            transferStarted(dataSpec)
            return remaining
        } catch (e: Exception) {
            received.close()
            throw e
        }
    }

    override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
        if (length == 0) return 0
        if (remaining == 0L) return C.RESULT_END_OF_INPUT
        val count = if (remaining < 0) length else minOf(remaining, length.toLong()).toInt()
        val n = stream?.read(buffer, offset, count) ?: C.RESULT_END_OF_INPUT
        if (n > 0) {
            if (remaining > 0) remaining -= n
            bytesTransferred(n)
        }
        return n
    }

    override fun close() {
        response?.close()
        if (stream != null) transferEnded()
        response = null
        stream = null
        uri = null
    }
}

@UnstableApi
class PlaybackService : MediaSessionService() {
    private lateinit var session: MediaSession
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val reports = Channel<Report>(Channel.UNLIMITED)

    private data class Report(val session: String, val position: Long, val paused: Boolean?)

    private var last: Report? = null

    override fun onCreate() {
        super.onCreate()
        val repo = MediaRepository((application as SailApplication).container.api)
        val source = DefaultMediaSourceFactory(DataSource.Factory { TicketSource(repo.api) })
        val player = ExoPlayer.Builder(this).setMediaSourceFactory(source).build()
        session = MediaSession.Builder(this, player).build()
        fun report(stop: Boolean = false) {
            val id = player.currentMediaItem?.mediaId ?: return
            val value =
                Report(
                    id,
                    player.currentPosition.coerceAtLeast(0) / 1000,
                    if (stop) null else !player.isPlaying,
                )
            last = if (stop) null else value
            reports.trySend(value)
        }
        player.addListener(
            object : Player.Listener {
                override fun onIsPlayingChanged(isPlaying: Boolean) = report()

                override fun onPositionDiscontinuity(
                    oldPosition: Player.PositionInfo,
                    newPosition: Player.PositionInfo,
                    reason: Int,
                ) {
                    val old = oldPosition.mediaItem?.mediaId
                    if (old != null && old != newPosition.mediaItem?.mediaId) {
                        reports.trySend(Report(old, oldPosition.positionMs / 1000, null))
                        last = null
                    }
                    report()
                }

                override fun onPlaybackStateChanged(playbackState: Int) {
                    if (playbackState == Player.STATE_ENDED) report(true)
                }
            }
        )
        scope.launch {
            for (r in reports) runCatching { repo.position(r.session, r.position, r.paused) }
            scope.cancel()
        }
        scope.launch {
            while (isActive) {
                delay(10000)
                if (last != null && player.isPlaying) report()
            }
        }
    }

    override fun onGetSession(controllerInfo: MediaSession.ControllerInfo) = session

    override fun onDestroy() {
        last?.let {
            reports.trySend(
                it.copy(position = session.player.currentPosition / 1000, paused = null)
            )
        }
        reports.close()
        session.player.release()
        session.release()
        super.onDestroy()
    }
}
