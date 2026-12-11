/*
 * MicYou — Turns your Android device into a high-quality PC microphone.
 * Copyright (C) 2026 LanRhyme <https://github.com/MicYou-Dev/MicYou>
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version, with the MicYou Plugin Exception.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
 * GNU General Public License for more details.
 */

// Added in the MicYou BT fork (2026-12): use a Bluetooth headset's microphone as the capture device.

package com.lanrhyme.micyou.audio

import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.media.AudioRecord
import android.os.Build
import android.os.SystemClock
import com.lanrhyme.micyou.R
import com.lanrhyme.micyou.util.Logger
import kotlinx.coroutines.delay

class BluetoothMicException(message: String) : IllegalStateException(message)

/**
 * Routes capture to a connected Bluetooth headset for one streaming session.
 *
 * Android keeps headsets in media (A2DP, output only) mode until an app asks for the call link,
 * so the microphone must be requested explicitly: setCommunicationDevice on Android 12+, and
 * startBluetoothSco before that. Both need MODIFY_AUDIO_SETTINGS only.
 */
class BluetoothMicRouter(private val context: Context) {
    private val manager = context.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private var acquired = false

    /** Opens the headset's call link, or throws [BluetoothMicException]. */
    suspend fun acquire() {
        if (!hasHeadset()) throw BluetoothMicException(context.getString(R.string.errorBluetoothMicNotFound))
        acquired = true
        request()
        waitUntil(LINK_TIMEOUT_MS) { isLinkUp() }
        Logger.i(TAG, "Bluetooth headset link is up")
    }

    /** Call after startRecording: confirms that the recorder really captures from the headset. */
    suspend fun awaitRecorderRoute(recorder: AudioRecord) {
        // Android may drop an idle communication request while the network connection is made.
        if (!isLinkUp()) request()
        preferHeadsetInput(recorder)
        waitUntil(ROUTE_TIMEOUT_MS) { isCapturingFrom(recorder) }
        Logger.i(TAG, "Recorder is using the Bluetooth headset microphone")
    }

    /** Asks for the headset again after Android or another app took the call link away. */
    fun reopen(recorder: AudioRecord) {
        if (isLinkUp()) {
            preferHeadsetInput(recorder)
            return
        }
        try {
            request()
        } catch (e: Exception) {
            Logger.w(TAG, "The Bluetooth headset is not back yet: ${e.message}")
        }
    }

    fun isCapturingFrom(recorder: AudioRecord): Boolean {
        if (!isLinkUp()) return false
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.N) return true
        return recorder.routedDevice?.let { isHeadset(it) } == true
    }

    /** Returns the headphones to normal media playback. Safe to call more than once. */
    @Suppress("DEPRECATION")
    fun release() {
        if (!acquired) return
        acquired = false
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                manager.clearCommunicationDevice()
            } else {
                manager.isBluetoothScoOn = false
                manager.stopBluetoothSco()
            }
        } catch (e: Exception) {
            Logger.w(TAG, "Failed to release the Bluetooth headset: ${e.message}")
        }
        try {
            manager.mode = AudioManager.MODE_NORMAL
        } catch (e: Exception) {
            Logger.w(TAG, "Failed to restore the audio mode: ${e.message}")
        }
    }

    @Suppress("DEPRECATION")
    private fun request() {
        manager.mode = AudioManager.MODE_IN_COMMUNICATION
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            val headset = manager.availableCommunicationDevices.firstOrNull { isHeadset(it) }
            if (headset == null || !manager.setCommunicationDevice(headset)) {
                throw BluetoothMicException(context.getString(R.string.errorBluetoothMicUnavailable))
            }
            Logger.i(TAG, "Requested Bluetooth headset (type=${headset.type})")
        } else {
            manager.startBluetoothSco()
            manager.isBluetoothScoOn = true
        }
    }

    fun hasHeadset(): Boolean = when {
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ->
            manager.availableCommunicationDevices.any { isHeadset(it) }
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.M ->
            manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS).any { isHeadset(it) }
        else -> manager.isBluetoothScoAvailableOffCall
    }

    private fun isLinkUp(): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            return manager.communicationDevice?.let { isHeadset(it) } == true
        }
        // This broadcast is sticky, so the current state can be read without a receiver.
        val state = context
            .registerReceiver(null, IntentFilter(AudioManager.ACTION_SCO_AUDIO_STATE_UPDATED))
        return state.scoState() == AudioManager.SCO_AUDIO_STATE_CONNECTED
    }

    private fun preferHeadsetInput(recorder: AudioRecord) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) return
        val input = manager.getDevices(AudioManager.GET_DEVICES_INPUTS).firstOrNull { isHeadset(it) } ?: return
        if (!recorder.setPreferredDevice(input)) Logger.w(TAG, "Android rejected the preferred headset input")
    }

    private suspend fun waitUntil(timeoutMs: Long, condition: () -> Boolean) {
        val deadline = SystemClock.elapsedRealtime() + timeoutMs
        while (!condition()) {
            if (SystemClock.elapsedRealtime() >= deadline) {
                throw BluetoothMicException(context.getString(R.string.errorBluetoothMicUnavailable))
            }
            delay(POLL_MS)
        }
    }

    private fun isHeadset(device: AudioDeviceInfo): Boolean =
        device.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO || device.type == TYPE_BLE_HEADSET

    private fun Intent?.scoState(): Int =
        this?.getIntExtra(AudioManager.EXTRA_SCO_AUDIO_STATE, AudioManager.SCO_AUDIO_STATE_DISCONNECTED)
            ?: AudioManager.SCO_AUDIO_STATE_DISCONNECTED

    companion object {
        private const val TAG = "BluetoothMicRouter"
        private const val LINK_TIMEOUT_MS = 8000L
        private const val ROUTE_TIMEOUT_MS = 4000L
        private const val POLL_MS = 50L

        /** How often the capture loop re-checks the route. */
        const val CHECK_INTERVAL_MS = 200L

        /** How long a lost route may take to come back before the phone microphone takes over. */
        const val LOST_TIMEOUT_MS = 6000L

        /** How often a lost route is requested again. */
        const val REOPEN_INTERVAL_MS = 1500L

        /** Audio buffered while the route was changing is dropped for this long. */
        const val SETTLE_MS = 300L

        // AudioDeviceInfo.TYPE_BLE_HEADSET, API 31
        private const val TYPE_BLE_HEADSET = 26
    }
}
