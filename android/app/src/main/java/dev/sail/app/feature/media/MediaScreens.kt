package dev.sail.app.feature.media

import android.app.Activity
import android.content.ComponentName
import android.content.pm.ActivityInfo
import android.media.MediaCodecList
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import androidx.media3.common.*
import androidx.media3.common.util.UnstableApi
import androidx.media3.session.MediaController
import androidx.media3.session.SessionToken
import androidx.media3.ui.PlayerView
import coil.compose.AsyncImage
import dev.sail.app.core.LocalAppContainer
import dev.sail.app.core.sailViewModel
import java.util.Locale
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.*

internal fun watchTime(seconds: Int) = "%d:%02d".format(Locale.ROOT, seconds / 60, seconds % 60)

private fun caps(): JsonObject {
    val types =
        MediaCodecList(MediaCodecList.REGULAR_CODECS)
            .codecInfos
            .filterNot { it.isEncoder }
            .flatMap { it.supportedTypes.toList() }
            .toSet()
    fun supported(vararg entries: Pair<String, String>) =
        JsonArray(entries.filter { it.second in types }.map { JsonPrimitive(it.first) })
    return buildJsonObject {
        put(
            "video",
            supported(
                "h264" to "video/avc",
                "hevc" to "video/hevc",
                "vp9" to "video/x-vnd.on2.vp9",
                "av1" to "video/av01",
            ),
        )
        put(
            "audio",
            supported(
                "aac" to "audio/mp4a-latm",
                "opus" to "audio/opus",
                "mp3" to "audio/mpeg",
                "flac" to "audio/flac",
            ),
        )
        put("containers", JsonArray(listOf("mp4", "webm", "mkv").map(::JsonPrimitive)))
    }
}

@androidx.annotation.OptIn(UnstableApi::class)
@Composable
fun MediaScreen(onBack: () -> Unit) {
    val vm = sailViewModel { MediaViewModel(MediaRepository(it.api)) }
    val state by vm.state.collectAsStateWithLifecycle()
    val context = LocalContext.current
    var controller by remember { mutableStateOf<MediaController?>(null) }
    var showSettings by rememberSaveable { mutableStateOf(false) }
    var connectionAttempt by remember { mutableIntStateOf(0) }
    var connectionFailed by remember { mutableStateOf(false) }
    var playbackFailed by remember { mutableStateOf(false) }
    var playing by rememberSaveable { mutableStateOf(false) }
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    DisposableEffect(context, connectionAttempt) {
        connectionFailed = false
        val future =
            MediaController.Builder(
                    context,
                    SessionToken(context, ComponentName(context, PlaybackService::class.java)),
                )
                .buildAsync()
        var disposed = false
        future.addListener(
            {
                if (!disposed) {
                    controller = runCatching { future.get() }.getOrNull()
                    connectionFailed = controller == null
                }
            },
            ContextCompat.getMainExecutor(context),
        )
        onDispose {
            disposed = true
            MediaController.releaseFuture(future)
        }
    }
    DisposableEffect(controller) {
        val current = controller
        playbackFailed = current?.playerError != null
        val listener =
            object : Player.Listener {
                override fun onPlayerErrorChanged(error: PlaybackException?) {
                    playbackFailed = error != null
                }
            }
        current?.addListener(listener)
        onDispose { current?.removeListener(listener) }
    }
    LaunchedEffect(state.tab, lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                try {
                    vm.poll()
                    vm.refreshRecent()
                } catch (e: CancellationException) {
                    throw e
                } catch (_: Exception) {
                    vm.pollFailed()
                }
                delay(if (state.tab == "Get" || state.tab == "Downloads") 2000 else 15000)
            }
        }
    }
    fun leavePlayer() {
        controller?.stop()
        controller?.clearMediaItems()
        playing = false
        state.detail?.let { vm.detail(it.id) }
    }
    BackHandler(enabled = playing || state.detail != null) {
        if (playing) leavePlayer() else vm.open(state.tab)
    }
    if (playing) {
        DisposableEffect(context) {
            val activity = context as? Activity
            val old = activity?.requestedOrientation
            activity?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            onDispose { if (old != null) activity.requestedOrientation = old }
        }
        Dialog(
            onDismissRequest = ::leavePlayer,
            properties =
                DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
        ) {
            Surface(Modifier.fillMaxSize()) {
                Column(Modifier.fillMaxSize().systemBarsPadding()) {
                    TextButton(onClick = ::leavePlayer) { Text("Close player") }
                    if (playbackFailed) {
                        Text("This video could not be played.")
                        TextButton(
                            onClick = {
                                controller?.prepare()
                                controller?.play()
                            }
                        ) {
                            Text("Retry")
                        }
                    }
                    AndroidView(
                        factory = { PlayerView(it) },
                        update = { it.player = controller },
                        modifier = Modifier.fillMaxSize(),
                    )
                }
            }
        }
        return
    }
    if (showSettings)
        MediaSettingsDialog(
            vm.repo,
            close = { showSettings = false },
            saved = {
                showSettings = false
                vm.open(state.tab)
            },
        )
    var filter by rememberSaveable(state.tab) { mutableStateOf("") }
    var sort by rememberSaveable(state.tab) { mutableStateOf("added") }
    val title = state.detail
    Column(Modifier.fillMaxSize().padding(12.dp)) {
        Row {
            TextButton(onClick = { if (title != null) vm.open(state.tab) else onBack() }) {
                Text("Back")
            }
            Text(
                "Movies & TV",
                Modifier.weight(1f),
                style = MaterialTheme.typography.headlineMedium,
            )
            TextButton(onClick = { showSettings = true }) { Text("Settings") }
        }
        Text(
            state.vpn.label,
            color =
                if (state.vpn.state == "down") MaterialTheme.colorScheme.error
                else MaterialTheme.colorScheme.primary,
        )
        Row(Modifier.horizontalScroll(rememberScrollState())) {
            listOf("Home", "Movies", "Shows", "Get", "Downloads").forEach { tab ->
                FilterChip(
                    selected = state.tab == tab,
                    onClick = { vm.open(tab) },
                    label = { Text(tab) },
                )
            }
        }
        if (connectionFailed) {
            Text("SAIL could not connect to the media player.")
            TextButton(onClick = { connectionAttempt++ }) { Text("Retry player") }
        }
        if (state.busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        state.error?.let {
            Text(it)
            TextButton(onClick = { vm.retry() }) { Text("Retry") }
        }
        if (title != null) {
            TitleDetail(title, vm, controller != null) { start, audio, sub ->
                vm.run {
                    val ticket = vm.repo.play(title, start, audio, sub, caps())
                    val item =
                        MediaItem.Builder()
                            .setMediaId(ticket.session)
                            .setUri(vm.repo.api.url(ticket.url).toString())
                            .setMediaMetadata(MediaMetadata.Builder().setTitle(title.title).build())
                            .setSubtitleConfigurations(
                                ticket.subtitles.map { track ->
                                    MediaItem.SubtitleConfiguration.Builder(
                                            android.net.Uri.parse(
                                                vm.repo.api.url(track.url).toString()
                                            )
                                        )
                                        .setMimeType(MimeTypes.TEXT_VTT)
                                        .setLanguage(track.lang)
                                        .setLabel(track.label)
                                        .setSelectionFlags(
                                            if (track.index == sub) C.SELECTION_FLAG_DEFAULT else 0
                                        )
                                        .build()
                                }
                            )
                    if (ticket.mode == "hls") item.setMimeType(MimeTypes.APPLICATION_M3U8)
                    controller?.apply {
                        setMediaItem(item.build(), ticket.start_s * 1000L)
                        prepare()
                        play()
                    }
                    playing = true
                }
            }
        } else
            when (state.tab) {
                "Get" -> GetScreen(vm, state)
                "Downloads" -> DownloadScreen(vm, state)
                else ->
                    LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        state.status?.let { status ->
                            if (status.jellyfin.state == "not_configured")
                                item {
                                    Text(
                                        "Finish the Jellyfin wizard and enter its API key in Settings."
                                    )
                                }
                            if (status.vpn.state == "not_configured")
                                item {
                                    Text(
                                        "Configure a Proton P2P WireGuard key on your SAIL host with port forwarding enabled."
                                    )
                                }
                            if (
                                status.downloader.state == "not_configured" ||
                                    status.indexer.state == "not_configured"
                            )
                                item {
                                    Text(
                                        "Start the media stack on your SAIL host with scripts/media-stack.sh up."
                                    )
                                }
                        }
                        if (state.tab == "Movies" || state.tab == "Shows") {
                            item {
                                OutlinedTextField(
                                    filter,
                                    { filter = it },
                                    label = { Text("Search your library") },
                                )
                                Row(Modifier.horizontalScroll(rememberScrollState())) {
                                    listOf(
                                            "added" to "Recently added",
                                            "title" to "Title",
                                            "year" to "Year",
                                        )
                                        .forEach { (value, label) ->
                                            FilterChip(
                                                selected = sort == value,
                                                onClick = {
                                                    sort = value
                                                    vm.filter(filter, sort)
                                                },
                                                label = { Text(label) },
                                            )
                                        }
                                    TextButton(onClick = { vm.filter(filter, sort) }) {
                                        Text("Search")
                                    }
                                }
                            }
                        }
                        state.shelves.forEach { (label, titles) ->
                            item { Text(label, style = MaterialTheme.typography.titleLarge) }
                            if (titles.isEmpty()) item { Text("No titles here yet.") }
                            if (state.tab == "Home") {
                                item {
                                    LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        items(titles, key = { it.id }) { entry ->
                                            Poster(entry, Modifier.width(132.dp)) {
                                                vm.detail(entry.id)
                                            }
                                        }
                                    }
                                }
                            } else {
                                items(titles.chunked(2)) { pair ->
                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                        for (entry in pair) Poster(entry, Modifier.weight(1f)) {
                                            vm.detail(entry.id)
                                        }
                                        if (pair.size == 1) Spacer(Modifier.weight(1f))
                                    }
                                }
                            }
                        }
                        if (state.cursor != null)
                            item { Button(onClick = vm::more) { Text("Load more") } }
                    }
            }
    }
}

@Composable
private fun Poster(entry: MediaTitle, modifier: Modifier, open: () -> Unit) {
    Card(onClick = open, modifier = modifier) {
        Artwork(entry.poster, Modifier.fillMaxWidth().aspectRatio(2f / 3f))
        entry.progress?.let {
            val fraction = it.position_s.toFloat() / (entry.runtime_s ?: 1).coerceAtLeast(1)
            LinearProgressIndicator(progress = { fraction.coerceIn(0f, 1f) })
        }
        Text(entry.title, Modifier.padding(8.dp))
    }
}

@Composable
private fun Artwork(path: String?, modifier: Modifier) {
    val app = LocalAppContainer.current
    AsyncImage(
        model = path?.let { app.api.url(it)?.toString() },
        imageLoader = app.imageLoader,
        contentDescription = null,
        contentScale = ContentScale.Crop,
        modifier = modifier,
    )
}

@Composable
private fun TitleDetail(
    title: MediaTitle,
    vm: MediaViewModel,
    ready: Boolean,
    play: (Int, Int?, Int?) -> Unit,
) {
    var audio by remember(title.id) { mutableStateOf<Int?>(null) }
    var sub by remember(title.id) { mutableStateOf<Int?>(null) }
    var season by remember(title.id) { mutableIntStateOf(0) }
    LazyColumn(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        item { Artwork(title.backdrop, Modifier.fillMaxWidth().aspectRatio(16f / 9f)) }
        item { Text(title.title, style = MaterialTheme.typography.headlineMedium) }
        item {
            Text(
                listOfNotNull(
                        title.year,
                        title.runtime_s?.let { "${it / 60} min" },
                        title.rating?.let { "★ $it" },
                    )
                    .joinToString(" · ")
            )
        }
        title.overview?.let { item { Text(it) } }
        if (title.kind != "series") {
            item { TrackMenu("Default audio", title.audio, audio) { audio = it } }
            item { TrackMenu("Subtitles off", title.subtitles, sub) { sub = it } }
            val pos = title.progress?.position_s ?: 0
            if (pos > 0)
                item {
                    Button(onClick = { play(pos, audio, sub) }, enabled = ready) {
                        Text("Resume from " + watchTime(pos))
                    }
                }
            item {
                Button(onClick = { play(0, audio, sub) }, enabled = ready) {
                    Text(if (pos > 0) "Play from start" else "Play")
                }
            }
        }
        item {
            TextButton(
                onClick = {
                    vm.run {
                        vm.repo.played(title)
                        vm.detail(title.id)
                    }
                }
            ) {
                Text(if (title.progress?.played == true) "Mark unwatched" else "Mark watched")
            }
        }
        if (title.seasons.isNotEmpty()) {
            item {
                Row(Modifier.horizontalScroll(rememberScrollState())) {
                    title.seasons.forEachIndexed { index, s ->
                        FilterChip(
                            selected = index == season,
                            onClick = { season = index },
                            label = { Text(s.title) },
                        )
                    }
                }
            }
            items(title.seasons[season].episodes) { episode ->
                TextButton(onClick = { vm.detail(episode.id) }) {
                    Text(
                        episode.title +
                            (episode.progress?.let { " · " + watchTime(it.position_s) } ?: "")
                    )
                }
            }
        }
    }
}

@Composable
private fun TrackMenu(
    initial: String,
    tracks: List<MediaTrack>,
    value: Int?,
    choose: (Int?) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    Box {
        TextButton(onClick = { expanded = true }) {
            Text(tracks.find { it.index == value }?.label ?: initial)
        }
        DropdownMenu(expanded, onDismissRequest = { expanded = false }) {
            DropdownMenuItem(
                text = { Text(initial) },
                onClick = {
                    choose(null)
                    expanded = false
                },
            )
            tracks.forEach { t ->
                DropdownMenuItem(
                    text = { Text(t.label) },
                    onClick = {
                        choose(t.index)
                        expanded = false
                    },
                )
            }
        }
    }
}

@Composable
private fun GetScreen(vm: MediaViewModel, state: MediaState) {
    var query by rememberSaveable { mutableStateOf("") }
    var kind by rememberSaveable { mutableStateOf("movie") }
    var show by rememberSaveable { mutableStateOf("") }
    var magnet by rememberSaveable { mutableStateOf("") }
    val context = LocalContext.current
    LazyColumn(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        item {
            OutlinedTextField(
                query,
                onValueChange = {
                    query = it
                    show = it
                },
                label = { Text("Search titles") },
            )
        }
        item {
            Row {
                listOf("movie" to "Movie", "tv" to "Show").forEach { (value, label) ->
                    FilterChip(
                        selected = kind == value,
                        onClick = {
                            kind = value
                            vm.clearHits()
                        },
                        label = { Text(label) },
                    )
                }
            }
        }
        if (kind == "tv")
            item {
                OutlinedTextField(
                    show,
                    onValueChange = { show = it },
                    label = { Text("Show name") },
                )
            }
        item {
            Button(onClick = { vm.search(query, kind) }, enabled = query.isNotBlank()) {
                Text("Search")
            }
        }
        // A magnet the owner already has: same category and show name, same VPN guard.
        item {
            OutlinedTextField(
                magnet,
                onValueChange = { magnet = it },
                label = { Text("Paste a magnet link") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
        }
        item {
            Button(
                enabled =
                    state.vpn.state == "connected" &&
                        magnet.trim().startsWith("magnet:?", ignoreCase = true) &&
                        (kind == "movie" || show.isNotBlank()),
                onClick = {
                    val link = magnet.trim()
                    vm.run {
                        vm.repo.addMagnet(link, kind, show)
                        magnet = ""
                        vm.open("Downloads")
                    }
                },
            ) {
                Text("Add magnet")
            }
        }
        if (state.hits.isEmpty()) item { Text("Only download what you have the right to.") }
        items(state.hits, key = { it.id }) { hit ->
            Card(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(12.dp)) {
                    Text(hit.title, style = MaterialTheme.typography.titleMedium)
                    Text(
                        listOfNotNull(
                                hit.size_bytes?.let {
                                    android.text.format.Formatter.formatShortFileSize(context, it)
                                },
                                "${hit.seeders} seeders",
                                "${hit.leechers} leechers",
                            )
                            .joinToString(" · ")
                    )
                    Button(
                        enabled =
                            state.vpn.state == "connected" &&
                                (kind == "movie" || show.isNotBlank()),
                        onClick = {
                            vm.run {
                                vm.repo.add(hit, kind, show)
                                vm.open("Downloads")
                            }
                        },
                    ) {
                        Text("Download")
                    }
                }
            }
        }
    }
}

@Composable
private fun DownloadScreen(vm: MediaViewModel, state: MediaState) {
    var removing by remember { mutableStateOf<Transfer?>(null) }
    val context = LocalContext.current
    LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        if (state.transfers.isEmpty()) item { Text("No downloads yet.") }
        items(state.transfers, key = { it.id }) { transfer ->
            Card(Modifier.fillMaxWidth()) {
                Column(Modifier.padding(12.dp)) {
                    Text(transfer.name, style = MaterialTheme.typography.titleMedium)
                    Text(
                        when (transfer.state) {
                            "guard_paused" -> "Waiting for VPN"
                            "done" -> "Complete"
                            "seeding" -> "Seeding · ratio ${transfer.ratio}"
                            else -> transfer.state.replaceFirstChar { it.uppercase() }
                        }
                    )
                    Text(
                        (if (transfer.kind == "tv") "Show" else "Movie") +
                            " · " +
                            (transfer.progress * 100).toInt() +
                            "%"
                    )
                    LinearProgressIndicator(
                        progress = { transfer.progress.coerceIn(0f, 1f) },
                        modifier = Modifier.fillMaxWidth(),
                    )
                    Text(
                        listOfNotNull(
                                android.text.format.Formatter.formatShortFileSize(
                                    context,
                                    transfer.down_bps,
                                ) + "/s",
                                transfer.eta_s?.let { "${(it + 59) / 60} min left" },
                                "${transfer.peers} peers",
                            )
                            .joinToString(" · ")
                    )
                    Row {
                        if (
                            transfer.state in
                                listOf(
                                    "queued",
                                    "downloading",
                                    "stalled",
                                    "seeding",
                                    "paused",
                                    "guard_paused",
                                )
                        ) {
                            val resume = transfer.state.endsWith("paused")
                            TextButton(
                                enabled = !resume || state.vpn.state == "connected",
                                onClick = {
                                    vm.run {
                                        vm.repo.change(
                                            transfer.id,
                                            if (resume) "resume" else "pause",
                                        )
                                        vm.poll()
                                    }
                                },
                            ) {
                                Text(if (resume) "Resume" else "Pause")
                            }
                        }
                        TextButton(onClick = { removing = transfer }) { Text("Remove") }
                        transfer.library_item_id?.let { id ->
                            TextButton(onClick = { vm.detail(id) }) { Text("Watch now") }
                        }
                    }
                }
            }
        }
    }
    removing?.let { transfer ->
        fun remove(mode: String) {
            removing = null
            vm.run {
                vm.repo.remove(transfer.id, mode)
                vm.poll()
            }
        }
        AlertDialog(
            onDismissRequest = { removing = null },
            title = { Text("Remove this download?") },
            text = { Text(transfer.name) },
            confirmButton = { TextButton(onClick = { remove("keep") }) { Text("Keep files") } },
            dismissButton = { TextButton(onClick = { remove("delete") }) { Text("Delete files") } },
        )
    }
}

@Composable
private fun MediaSettingsDialog(repo: MediaRepository, close: () -> Unit, saved: () -> Unit) {
    val scope = rememberCoroutineScope()
    var values by remember { mutableStateOf<MediaSettings?>(null) }
    var url by remember { mutableStateOf("http://127.0.0.1:18096") }
    var key by remember { mutableStateOf("") }
    var ratio by remember { mutableStateOf("") }
    var hours by remember { mutableStateOf("") }
    var active by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    var attempt by remember { mutableIntStateOf(0) }
    LaunchedEffect(attempt) {
        try {
            val current = repo.settings()
            values = current
            url = current.jellyfin_url ?: url
            ratio = current.seed_ratio_limit.toString()
            hours = current.seed_time_limit_h.toString()
            active = current.max_active.toString()
            error = null
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            error = "Settings could not be loaded."
        }
    }
    fun submit(action: suspend () -> Unit) {
        if (busy) return
        busy = true
        scope.launch {
            try {
                action()
                saved()
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                error = "Check these settings and try again."
            } finally {
                busy = false
            }
        }
    }
    AlertDialog(
        onDismissRequest = close,
        title = { Text("Media settings") },
        text = {
            LazyColumn(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                item { OutlinedTextField(url, { url = it }, label = { Text("Jellyfin URL") }) }
                item {
                    OutlinedTextField(
                        key,
                        { key = it },
                        label = { Text("Jellyfin API key") },
                        visualTransformation = PasswordVisualTransformation(),
                        singleLine = true,
                    )
                }
                item {
                    Button(
                        enabled = !busy && key.isNotBlank(),
                        onClick = { submit { repo.connect(url, key) } },
                    ) {
                        Text("Connect Jellyfin")
                    }
                }
                if (values != null) {
                    item {
                        OutlinedTextField(
                            ratio,
                            { ratio = it },
                            label = { Text("Seeding ratio limit") },
                        )
                    }
                    item {
                        OutlinedTextField(hours, { hours = it }, label = { Text("Seeding hours") })
                    }
                    item {
                        OutlinedTextField(
                            active,
                            { active = it },
                            label = { Text("Maximum active downloads") },
                        )
                    }
                }
                error?.let { message ->
                    item {
                        Text(message)
                        if (values == null) TextButton(onClick = { attempt++ }) { Text("Retry") }
                    }
                }
            }
        },
        confirmButton = {
            Button(
                enabled =
                    !busy &&
                        values != null &&
                        (ratio.toDoubleOrNull() ?: -1.0) >= 0 &&
                        (hours.toIntOrNull() ?: -1) >= 0 &&
                        (active.toIntOrNull() ?: 0) > 0,
                onClick = {
                    submit {
                        repo.save(
                            MediaSettings(
                                values?.jellyfin_url,
                                ratio.toDouble(),
                                hours.toInt(),
                                active.toInt(),
                            )
                        )
                    }
                },
            ) {
                Text("Save")
            }
        },
        dismissButton = { TextButton(onClick = close) { Text("Close") } },
    )
}
