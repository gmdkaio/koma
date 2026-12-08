package dev.koma.app.data

import android.content.Context
import coil3.ImageLoader
import coil3.disk.DiskCache
import coil3.disk.directory
import coil3.memory.MemoryCache
import coil3.network.okhttp.OkHttpNetworkFetcherFactory
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import java.io.File
import java.util.concurrent.TimeUnit

object KomaImageLoader {
    @Volatile
    private var instance: ImageLoader? = null

    fun get(context: Context): ImageLoader {
        instance?.let { return it }
        return synchronized(this) {
            instance?.let { return@synchronized it }
            val app = context.applicationContext
            val auth = AuthManager(app)
            val http = OkHttpClient.Builder()
                .connectTimeout(20, TimeUnit.SECONDS)
                .readTimeout(45, TimeUnit.SECONDS)
                .writeTimeout(60, TimeUnit.SECONDS)
                .addInterceptor { chain ->
                    val req = chain.request()
                    val host = req.url.host
                    val needsAuth = host.endsWith("googleapis.com") || host.endsWith("googleusercontent.com")
                    if (!needsAuth) return@addInterceptor chain.proceed(req)
                    val token = auth.currentAccessTokenBlocking()
                        ?: runCatching { runBlocking { auth.getValidAccessToken() } }.getOrNull()
                    val nextReq = if (!token.isNullOrBlank()) {
                        req.newBuilder().header("Authorization", "Bearer $token").build()
                    } else {
                        req
                    }
                    chain.proceed(nextReq)
                }
                .build()

            ImageLoader.Builder(app)
                .components { add(OkHttpNetworkFetcherFactory(callFactory = { http })) }
                .memoryCache {
                    MemoryCache.Builder()
                        .maxSizePercent(app, 0.25)
                        .build()
                }
                .diskCache {
                    DiskCache.Builder()
                        .directory(File(app.cacheDir, "coil_thumbs"))
                        .maxSizeBytes(150L * 1024L * 1024L)
                        .build()
                }
                .build()
                .also { instance = it }
        }
    }
}
