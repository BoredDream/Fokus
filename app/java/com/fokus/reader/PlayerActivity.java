package com.fokus.reader;

import android.app.Activity;
import android.content.Intent;
import android.graphics.Color;
import android.media.MediaPlayer;
import android.net.Uri;
import android.os.Bundle;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.view.Window;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.LinearLayout;
import android.widget.MediaController;
import android.widget.TextView;
import android.widget.Toast;
import android.widget.VideoView;

/**
 * In-app full-screen player for D02. It is launched by the Rust controller with
 * an explicit Intent and only receives the media URL, the original-page URL and
 * the article title. No Miniflux token or credential is ever passed here.
 *
 * <p>The system MediaController supplies play/pause, seeking and the
 * progress/duration labels. The top bar adds the title, close, "open original"
 * and playback speed controls. Direct media and HLS URLs play in the VideoView;
 * platform iframe pages (for example a YouTube embed page) cannot be decoded by
 * VideoView, so playback failure returns to the detail page with a message
 * where the original link is still available.</p>
 */
public class PlayerActivity extends Activity {
    private static final float[] SPEEDS = {1.0f, 1.25f, 1.5f, 2.0f};

    private VideoView videoView;
    private MediaPlayer mediaPlayer;
    private Button speedButton;
    private int speedIndex = 0;
    private String fallbackUrl = "";

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        requestWindowFeature(Window.FEATURE_NO_TITLE);
        getWindow().setFlags(
                WindowManager.LayoutParams.FLAG_FULLSCREEN,
                WindowManager.LayoutParams.FLAG_FULLSCREEN);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);

        Intent intent = getIntent();
        String videoUrl = intent == null ? null : intent.getStringExtra("video_url");
        String fallback = intent == null ? null : intent.getStringExtra("fallback_url");
        String title = intent == null ? null : intent.getStringExtra("title");
        fallbackUrl = fallback == null ? "" : fallback.trim();
        if (videoUrl == null || videoUrl.trim().isEmpty()) {
            finish();
            return;
        }

        FrameLayout root = new FrameLayout(this);
        root.setBackgroundColor(Color.BLACK);

        videoView = new VideoView(this);
        FrameLayout.LayoutParams videoParams = new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT);
        videoParams.gravity = Gravity.CENTER;
        root.addView(videoView, videoParams);

        MediaController controller = new MediaController(this);
        controller.setAnchorView(videoView);
        videoView.setMediaController(controller);
        videoView.setOnPreparedListener(new MediaPlayer.OnPreparedListener() {
            @Override
            public void onPrepared(MediaPlayer mp) {
                mediaPlayer = mp;
                videoView.start();
            }
        });
        videoView.setOnCompletionListener(new MediaPlayer.OnCompletionListener() {
            @Override
            public void onCompletion(MediaPlayer mp) {
                finish();
            }
        });
        videoView.setOnErrorListener(new MediaPlayer.OnErrorListener() {
            @Override
            public boolean onError(MediaPlayer mp, int what, int extra) {
                Toast.makeText(
                        PlayerActivity.this,
                        "\u65e0\u6cd5\u5728\u5e94\u7528\u5185\u64ad\u653e\uff0c\u5df2\u8fd4\u56de\u8be6\u60c5\uff1b\u53ef\u70b9\u539f\u6587\u5728\u6d4f\u89c8\u5668\u89c2\u770b",
                        Toast.LENGTH_LONG).show();
                finish();
                return true;
            }
        });

        LinearLayout topBar = new LinearLayout(this);
        topBar.setOrientation(LinearLayout.HORIZONTAL);
        topBar.setGravity(Gravity.CENTER_VERTICAL);
        topBar.setBackgroundColor(0x99000000);
        topBar.setPadding(12, 8, 12, 8);

        Button close = new Button(this);
        close.setText("\u2039 \u8fd4\u56de");
        close.setTextColor(Color.WHITE);
        close.setTextSize(14);
        close.setAllCaps(false);
        close.setBackgroundColor(Color.TRANSPARENT);
        close.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View view) {
                finish();
            }
        });
        topBar.addView(close);

        TextView titleView = new TextView(this);
        titleView.setText(TextUtils.isEmpty(title) ? "\u89c6\u9891" : title);
        titleView.setTextColor(Color.WHITE);
        titleView.setTextSize(16);
        titleView.setSingleLine(true);
        titleView.setEllipsize(TextUtils.TruncateAt.END);
        titleView.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams titleParams = new LinearLayout.LayoutParams(
                0, LinearLayout.LayoutParams.WRAP_CONTENT, 1.0f);
        titleParams.setMargins(8, 0, 8, 0);
        topBar.addView(titleView, titleParams);

        if (!fallbackUrl.isEmpty()) {
            Button original = new Button(this);
            original.setText("\u539f\u6587");
            original.setTextColor(Color.WHITE);
            original.setTextSize(14);
            original.setAllCaps(false);
            original.setBackgroundColor(Color.TRANSPARENT);
            original.setOnClickListener(new View.OnClickListener() {
                @Override
                public void onClick(View view) {
                    openOriginal();
                }
            });
            topBar.addView(original);
        }

        speedButton = new Button(this);
        speedButton.setText("1.0x");
        speedButton.setTextColor(Color.WHITE);
        speedButton.setTextSize(14);
        speedButton.setAllCaps(false);
        speedButton.setBackgroundColor(Color.TRANSPARENT);
        speedButton.setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View view) {
                cycleSpeed();
            }
        });
        topBar.addView(speedButton);

        FrameLayout.LayoutParams barParams = new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.TOP);
        root.addView(topBar, barParams);

        setContentView(root);
        try {
            videoView.setVideoURI(Uri.parse(videoUrl.trim()));
            videoView.requestFocus();
        } catch (Exception error) {
            Toast.makeText(
                    this,
                    "\u65e0\u6cd5\u5728\u5e94\u7528\u5185\u64ad\u653e\uff0c\u5df2\u8fd4\u56de\u8be6\u60c5\uff1b\u53ef\u70b9\u539f\u6587\u5728\u6d4f\u89c8\u5668\u89c2\u770b",
                    Toast.LENGTH_LONG).show();
            finish();
        }
    }

    private void openOriginal() {
        if (fallbackUrl == null || fallbackUrl.isEmpty()) {
            return;
        }
        try {
            if (videoView != null) {
                videoView.pause();
            }
            Intent browser = new Intent(Intent.ACTION_VIEW, Uri.parse(fallbackUrl));
            browser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            startActivity(browser);
        } catch (Exception ignored) {
            Toast.makeText(this, "\u65e0\u6cd5\u6253\u5f00\u6d4f\u89c8\u5668", Toast.LENGTH_SHORT).show();
        }
    }

    private void cycleSpeed() {
        speedIndex = (speedIndex + 1) % SPEEDS.length;
        float speed = SPEEDS[speedIndex];
        if (speedButton != null) {
            speedButton.setText(String.format(java.util.Locale.US, "%.2fx", speed).replace(".00", ".0"));
        }
        if (mediaPlayer != null) {
            try {
                mediaPlayer.setPlaybackParams(mediaPlayer.getPlaybackParams().setSpeed(speed));
            } catch (Exception ignored) {
                // Some media/ROM combinations reject playback params; keep the
                // current speed and leave playback untouched.
            }
        }
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            getWindow().getDecorView().setSystemUiVisibility(
                    View.SYSTEM_UI_FLAG_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
        }
    }

    @Override
    public void onBackPressed() {
        if (videoView != null) {
            videoView.stopPlayback();
        }
        super.onBackPressed();
    }

    @Override
    protected void onPause() {
        super.onPause();
        if (videoView != null) {
            videoView.pause();
        }
    }

    @Override
    protected void onDestroy() {
        if (videoView != null) {
            videoView.stopPlayback();
        }
        super.onDestroy();
    }
}
