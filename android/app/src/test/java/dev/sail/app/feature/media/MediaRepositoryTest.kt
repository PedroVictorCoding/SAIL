package dev.sail.app.feature.media

import dev.sail.app.core.net.SailApi
import dev.sail.app.core.net.ServerConfig
import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class MediaRepositoryTest {
    @Test
    fun pauseAndStopReportSecondsWithOwnerAuthorization() = runTest {
        MockWebServer().use { server ->
            val repo = MediaRepository(SailApi({ ServerConfig(server.url("/"), "owner") }))
            listOf(true, null).forEach { paused ->
                server.enqueue(MockResponse().setResponseCode(204))
                repo.position("one/two", 2400, paused)
                val req = server.takeRequest()
                val action = if (paused == null) "stop" else "progress"
                assertEquals("/api/media/sessions/one%2Ftwo/$action", req.path)
                assertEquals("Bearer owner", req.getHeader("Authorization"))
                val body = Json.parseToJsonElement(req.body.readUtf8()).jsonObject
                assertEquals("2400", body["position_s"].toString())
                if (paused == null) assertNull(body["paused"])
                else assertEquals("true", body["paused"].toString())
            }
        }
    }

    @Test
    fun searchPreservesQueryAndRanksBySeeders() = runTest {
        MockWebServer().use { server ->
            server.enqueue(
                MockResponse()
                    .setBody(
                        """
                {"results":[
                    {"id":"a","title":"One","size_bytes":null,"seeders":1,"leechers":0},
                    {"id":"b","title":"Two","size_bytes":24000,"seeders":15,"leechers":1}
                ]}
            """
                            .trimIndent()
                    )
            )
            val repo = MediaRepository(SailApi({ ServerConfig(server.url("/"), "owner") }))
            assertEquals(listOf("b", "a"), repo.search("A & B", "tv").map { it.id })
            assertEquals("A & B", server.takeRequest().requestUrl?.queryParameter("q"))
        }
    }

    @Test
    fun pastedMagnetIsSentAsMagnetNotResultId() = runTest {
        MockWebServer().use { server ->
            server.enqueue(MockResponse().setResponseCode(201).setBody("{}"))
            val repo = MediaRepository(SailApi({ ServerConfig(server.url("/"), "owner") }))
            val link = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Sintel"
            repo.addMagnet(link, "tv", "Sintel")
            val req = server.takeRequest()
            assertEquals("/api/media/downloads", req.path)
            assertEquals("POST", req.method)
            val body = Json.parseToJsonElement(req.body.readUtf8()).jsonObject
            assertEquals("\"$link\"", body["magnet"].toString())
            assertEquals("\"tv\"", body["kind"].toString())
            assertEquals("\"Sintel\"", body["show"].toString())
            assertNull(body["result_id"])
        }
    }

    @Test
    fun vpnAndResumeLabelsAreHumanReadable() {
        assertEquals("Protected · Netherlands", Vpn("connected", "Netherlands").label)
        assertEquals("VPN down — downloads paused", Vpn("down").label)
        assertEquals("40:00", watchTime(2400))
    }
}
