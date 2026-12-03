package dev.sail.app.feature.media

import dev.sail.app.core.net.ApiResult
import dev.sail.app.core.net.SailApi
import java.net.URLEncoder
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

@Serializable data class MediaProgress(val position_s: Int = 0, val played: Boolean = false)

@Serializable data class MediaTrack(val index: Int, val label: String, val lang: String? = null)

@Serializable data class Season(val number: Int, val title: String, val episodes: List<MediaTitle>)

@Serializable
data class MediaTitle(
    val id: String,
    val title: String,
    val kind: String,
    val poster: String? = null,
    val backdrop: String? = null,
    val year: Int? = null,
    val overview: String? = null,
    val runtime_s: Int? = null,
    val rating: Double? = null,
    val progress: MediaProgress? = null,
    val seasons: List<Season> = emptyList(),
    val audio: List<MediaTrack> = emptyList(),
    val subtitles: List<MediaTrack> = emptyList(),
)

@Serializable data class Titles(val items: List<MediaTitle>, val next: String? = null)

@Serializable data class Health(val state: String)

@Serializable
data class Vpn(val state: String, val country: String? = null) {
    val label: String
        get() =
            when (state) {
                "connected" -> listOfNotNull("Protected", country).joinToString(" · ")
                "not_configured" -> "VPN not set up"
                "down" -> "VPN down — downloads paused"
                "connecting" -> "VPN connecting — downloads paused"
                else -> "VPN status unavailable"
            }
}

@Serializable
data class MediaStatus(
    val vpn: Vpn,
    val jellyfin: Health,
    val indexer: Health,
    val downloader: Health,
)

@Serializable
data class SearchHit(
    val id: String,
    val title: String,
    val size_bytes: Long?,
    val seeders: Int,
    val leechers: Int,
    val uploaded: String? = null,
)

@Serializable data class SearchHits(val results: List<SearchHit>)

@Serializable
data class Transfer(
    val id: String,
    val name: String,
    val kind: String,
    val state: String,
    val progress: Float,
    val down_bps: Long,
    val eta_s: Long?,
    val peers: Int,
    val ratio: Double,
    val library_item_id: String? = null,
)

@Serializable data class Transfers(val downloads: List<Transfer>, val vpn: Vpn, val guard: String)

@Serializable
data class MediaSettings(
    val jellyfin_url: String?,
    val seed_ratio_limit: Double,
    val seed_time_limit_h: Int,
    val max_active: Int,
)

@Serializable
data class Subtitle(val index: Int, val label: String, val lang: String?, val url: String)

@Serializable
data class PlayTicket(
    val session: String,
    val mode: String,
    val url: String,
    val start_s: Int,
    val subtitles: List<Subtitle>,
)

private fun <T> ApiResult<T>.value(): T =
    when (this) {
        is ApiResult.Ok -> data
        is ApiResult.Err -> throw IllegalStateException("SAIL could not finish that request.")
    }

class MediaRepository(val api: SailApi) {
    private val base = "/api/media"

    private fun encode(value: String) = URLEncoder.encode(value, "UTF-8").replace("+", "%20")

    suspend fun status() = api.get<MediaStatus>("$base/status").value()

    suspend fun shelf(name: String) = api.get<Titles>("$base/$name").value().items

    suspend fun library(
        kind: String,
        cursor: String? = null,
        query: String = "",
        sort: String = "added",
    ) =
        api.get<Titles>(
                "$base/library?kind=$kind&sort=$sort&q=" +
                    encode(query) +
                    (cursor?.let { "&cursor=" + encode(it) } ?: "")
            )
            .value()

    suspend fun item(id: String) = api.get<MediaTitle>("$base/items/" + encode(id)).value()

    suspend fun connect(url: String, key: String) =
        post(
            "/settings/jellyfin",
            buildJsonObject {
                put("url", url)
                put("api_key", key)
            },
        )

    suspend fun settings() = api.get<MediaSettings>("$base/settings").value()

    suspend fun save(settings: MediaSettings) =
        api.putJson<MediaSettings, JsonElement?>("$base/settings", settings).value()

    suspend fun transfers() = api.get<Transfers>("$base/downloads").value()

    suspend fun search(q: String, kind: String) =
        api.get<SearchHits>("$base/search?q=" + encode(q) + "&kind=$kind")
            .value()
            .results
            .sortedByDescending { it.seeders }

    suspend fun add(hit: SearchHit, kind: String, show: String) =
        post(
            "/downloads",
            buildJsonObject {
                put("result_id", hit.id)
                put("kind", kind)
                if (kind == "tv") put("show", show)
            },
        )

    suspend fun addMagnet(magnet: String, kind: String, show: String) =
        post(
            "/downloads",
            buildJsonObject {
                put("magnet", magnet)
                put("kind", kind)
                if (kind == "tv") put("show", show)
            },
        )

    suspend fun change(id: String, verb: String) =
        post("/downloads/" + encode(id) + "/" + verb, buildJsonObject {})

    suspend fun remove(id: String, files: String) =
        api.deleteUnit("$base/downloads/" + encode(id) + "?files=$files").value()

    suspend fun played(item: MediaTitle) =
        post(
            "/items/" + encode(item.id) + "/played",
            buildJsonObject { put("played", item.progress?.played != true) },
        )

    suspend fun play(item: MediaTitle, start: Int, audio: Int?, sub: Int?, caps: JsonObject) =
        api.postJson<JsonObject, PlayTicket>(
                "$base/items/" + encode(item.id) + "/play",
                buildJsonObject {
                    put("client", "android")
                    put("caps", caps)
                    put("start_s", start)
                    audio?.let { put("audio_index", it) }
                    sub?.let { put("subtitle_index", it) }
                },
            )
            .value()

    suspend fun position(session: String, seconds: Long, paused: Boolean?) =
        post(
            "/sessions/" + encode(session) + if (paused == null) "/stop" else "/progress",
            buildJsonObject {
                put("position_s", seconds)
                paused?.let { put("paused", it) }
            },
        )

    private suspend fun post(path: String, data: JsonObject) =
        api.postJson<JsonObject, JsonElement?>(base + path, data).value()
}
