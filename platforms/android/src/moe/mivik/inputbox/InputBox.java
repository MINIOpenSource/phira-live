package moe.mivik.inputbox;

import android.app.Activity;
import android.app.AlertDialog;
import android.text.InputType;
import android.widget.EditText;
import android.widget.LinearLayout;

import java.lang.ref.WeakReference;

public class InputBox {
    private static WeakReference<Activity> sActivity = new WeakReference<>(null);

    public static void setActivity(Activity activity) {
        sActivity = new WeakReference<>(activity);
    }

    public static native void inputCallback(long callback, String text);

    public static String showInput(
            final long callback,
            final String title,
            final String prompt,
            final String defaultText,
            final String okLabel,
            final String cancelLabel,
            final String mode,
            final boolean autoWrap,
            final boolean scrollToEnd
    ) {
        final Activity act = sActivity.get();
        if (act == null || act.isFinishing()) {
            return "Activity not available";
        }
        act.runOnUiThread(() -> {
            final EditText edit = new EditText(act);
            edit.setText(defaultText != null ? defaultText : "");
            if ("password".equals(mode)) {
                edit.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
            } else if ("multiline".equals(mode)) {
                edit.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE);
                edit.setSingleLine(false);
            } else {
                edit.setSingleLine(true);
            }
            if (scrollToEnd && edit.getText() != null) {
                edit.setSelection(edit.getText().length());
            }

            LinearLayout container = new LinearLayout(act);
            container.setOrientation(LinearLayout.VERTICAL);
            int pad = (int) (18 * act.getResources().getDisplayMetrics().density);
            container.setPadding(pad, pad / 2, pad, 0);
            container.addView(edit);

            final boolean[] delivered = { false };
            AlertDialog.Builder b = new AlertDialog.Builder(act)
                    .setTitle(title != null ? title : "")
                    .setView(container)
                    .setPositiveButton(okLabel != null ? okLabel : "OK", (d, w) -> {
                        if (!delivered[0]) {
                            delivered[0] = true;
                            inputCallback(callback, edit.getText().toString());
                        }
                    })
                    .setNegativeButton(cancelLabel != null ? cancelLabel : "Cancel", (d, w) -> {
                        if (!delivered[0]) {
                            delivered[0] = true;
                            inputCallback(callback, null);
                        }
                    })
                    .setOnCancelListener(d -> {
                        if (!delivered[0]) {
                            delivered[0] = true;
                            inputCallback(callback, null);
                        }
                    });
            if (prompt != null && !prompt.isEmpty()) {
                b.setMessage(prompt);
            }
            b.show();
        });
        return null;
    }
}
