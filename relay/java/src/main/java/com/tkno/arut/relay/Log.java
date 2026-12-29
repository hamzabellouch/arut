/*
 * Copyright (C) 2017 Tkno
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

package com.tkno.arut.relay;

import java.io.PrintStream;
import java.text.DateFormat;
import java.text.SimpleDateFormat;
import java.util.ArrayDeque;
import java.util.Date;
import java.util.Deque;
import java.util.Locale;

public final class Log {

    public enum Level {
        VERBOSE("V"),
        DEBUG("D"),
        INFO("I"),
        WARNING("W"),
        ERROR("E");

        private final String id;

        Level(String id) {
            this.id = id;
        }
    }

    private static final int STATUS_LINE_COUNT = 6;
    private static final int MAX_EVENT_LINES = 8;
    private static final int MAX_EVENT_CHARS = 78;
    private static final int TRUNCATE_SUFFIX_LEN = 3;
    private static final String SEPARATOR = "--------------------------------------------------------------------";

    private static Level threshold = Level.INFO;
    private static boolean statusEnabled;
    private static boolean cursorHidden;
    private static int activeRows;
    private static String[] lastStatusLines;
    private static final Deque<String> EVENTS = new ArrayDeque<>();
    private static final Object CONSOLE_LOCK = new Object();

    private static final ThreadLocal<DateFormat> FORMAT = ThreadLocal.withInitial(
            () -> new SimpleDateFormat("yyyy-MM-dd HH:mm:ss.SSS"));
    private static final ThreadLocal<DateFormat> SHORT_FORMAT = ThreadLocal.withInitial(
            () -> new SimpleDateFormat("HH:mm:ss"));

    private Log() {
        // not instantiable
    }

    public static Level getThreshold() {
        return threshold;
    }

    public static void setThreshold(Level threshold) {
        Log.threshold = threshold;
    }

    public static boolean isVerboseMode() {
        return threshold.ordinal() <= Level.DEBUG.ordinal();
    }

    public static boolean enableStatusDisplay() {
        synchronized (CONSOLE_LOCK) {
            if (isVerboseMode() || System.console() == null || !supportsAnsi()) {
                return false;
            }
            if (statusEnabled) {
                return true;
            }
            statusEnabled = true;
            if (!cursorHidden) {
                System.out.print("\u001b[?25l");
                System.out.flush();
                cursorHidden = true;
            }
            return true;
        }
    }

    public static void updateStatus(String[] lines) {
        synchronized (CONSOLE_LOCK) {
            if (!statusEnabled) {
                return;
            }
            if (activeRows >= STATUS_LINE_COUNT && lastStatusLines != null && lastStatusLines.length == lines.length) {
                String diff = buildDiffUpdate(activeRows, lastStatusLines, lines);
                if (diff != null) {
                    System.out.print(diff);
                    System.out.flush();
                }
            } else {
                StringBuilder sb = new StringBuilder();
                appendStatusLines(sb, lines);
                appendEventsSection(sb);
                System.out.print(sb.toString());
                System.out.flush();
                activeRows = STATUS_LINE_COUNT + (EVENTS.isEmpty() ? 0 : 1 + EVENTS.size());
            }
            lastStatusLines = lines;
        }
    }

    public static void finishStatus() {
        synchronized (CONSOLE_LOCK) {
            if (cursorHidden) {
                System.out.print("\u001b[?25h");
                System.out.flush();
                cursorHidden = false;
            }
            statusEnabled = false;
            activeRows = 0;
            lastStatusLines = null;
            EVENTS.clear();
        }
    }

    private static void appendStatusLines(StringBuilder sb, String[] lines) {
        for (String line : lines) {
            sb.append(line).append("\u001b[K\n");
        }
    }

    private static void appendEventsSection(StringBuilder sb) {
        if (EVENTS.isEmpty()) {
            return;
        }
        sb.append(SEPARATOR).append("\u001b[K\n");
        for (String ev : EVENTS) {
            sb.append(ev).append("\u001b[K\n");
        }
    }

    private static String sanitizeEventLine(String raw) {
        String single = raw.replace('\r', ' ').replace('\n', ' ');
        if (single.length() <= MAX_EVENT_CHARS) {
            return single;
        }
        return single.substring(0, MAX_EVENT_CHARS - TRUNCATE_SUFFIX_LEN) + "...";
    }

    private static String buildDiffUpdate(int rows, String[] prev, String[] next) {
        StringBuilder sb = new StringBuilder();
        int curRow = rows;
        boolean changed = false;
        for (int i = 0; i < next.length; ++i) {
            if (!prev[i].equals(next[i])) {
                changed = true;
                if (i < curRow) {
                    sb.append("\u001b[").append(curRow - i).append('A');
                } else if (i > curRow) {
                    sb.append("\u001b[").append(i - curRow).append('B');
                }
                int minLen = Math.min(prev[i].length(), next[i].length());
                int prefix = 0;
                while (prefix < minLen && prev[i].charAt(prefix) == next[i].charAt(prefix)) {
                    ++prefix;
                }
                // Jump straight to the first changed column (1-indexed) so unchanged text is untouched.
                sb.append("\u001b[").append(prefix + 1).append('G').append(next[i].substring(prefix));
                if (next[i].length() < prev[i].length()) {
                    sb.append("\u001b[K");
                }
                curRow = i;
            }
        }
        if (!changed) {
            return null;
        }
        if (curRow < rows) {
            sb.append("\u001b[").append(rows - curRow).append("B\r");
        }
        return sb.toString();
    }

    private static boolean supportsAnsi() {
        String os = System.getProperty("os.name");
        boolean windows = os != null && os.toLowerCase(Locale.ENGLISH).contains("win");
        if (!windows) {
            return true;
        }
        if ("1".equals(System.getenv("ARUT_ANSI"))) {
            return true;
        }
        String term = System.getenv("TERM");
        return System.getenv("WT_SESSION") != null
                || (term != null && !"dumb".equalsIgnoreCase(term))
                || System.getenv("TERM_PROGRAM") != null
                || System.getenv("ANSICON") != null
                || System.getenv("ConEmuANSI") != null;
    }

    public static boolean isEnabled(Level level) {
        return level.ordinal() >= threshold.ordinal();
    }

    public static boolean isVerboseEnabled() {
        return isEnabled(Level.VERBOSE);
    }

    public static boolean isDebugEnabled() {
        return isEnabled(Level.DEBUG);
    }

    public static boolean isInfoEnabled() {
        return isEnabled(Level.INFO);
    }

    public static boolean isWarningEnabled() {
        return isEnabled(Level.WARNING);
    }

    public static boolean isErrorEnabled() {
        return isEnabled(Level.ERROR);
    }

    private static String getDate() {
        return FORMAT.get().format(new Date());
    }

    private static String format(Level level, String tag, String message) {
        return getDate() + " " + level.id + " " + tag + ": " + message;
    }

    private static void l(Level level, PrintStream stream, String tag, String message, Throwable e) {
        if (!isEnabled(level)) {
            return;
        }
        synchronized (CONSOLE_LOCK) {
            if (statusEnabled) {
                // In live pinned mode, INFO lifecycle states update Status: in place (no scrolling lines).
                if (level.ordinal() < Level.WARNING.ordinal()) {
                    return;
                }
                String shortDate = SHORT_FORMAT.get().format(new Date());
                String eventMsg = sanitizeEventLine(shortDate + " " + level.id + " " + tag + ": " + message);
                EVENTS.addLast(eventMsg);
                while (EVENTS.size() > MAX_EVENT_LINES) {
                    EVENTS.removeFirst();
                }
                if (activeRows >= STATUS_LINE_COUNT) {
                    StringBuilder sb = new StringBuilder();
                    int up = activeRows - STATUS_LINE_COUNT;
                    if (up > 0) {
                        sb.append("\u001b[").append(up).append("A\r");
                    }
                    appendEventsSection(sb);
                    System.out.print(sb.toString());
                    System.out.flush();
                    activeRows = STATUS_LINE_COUNT + 1 + EVENTS.size();
                }
                return;
            }
            stream.println(format(level, tag, message));
            if (e != null) {
                e.printStackTrace();
            }
        }
    }

    public static void v(String tag, String message, Throwable e) {
        l(Level.VERBOSE, System.out, tag, message, e);
    }

    public static void v(String tag, String message) {
        v(tag, message, null);
    }

    public static void d(String tag, String message, Throwable e) {
        l(Level.DEBUG, System.out, tag, message, e);
    }

    public static void d(String tag, String message) {
        d(tag, message, null);
    }

    public static void i(String tag, String message, Throwable e) {
        l(Level.INFO, System.out, tag, message, e);
    }

    public static void i(String tag, String message) {
        i(tag, message, null);
    }

    public static void w(String tag, String message, Throwable e) {
        l(Level.WARNING, System.out, tag, message, e);
    }

    public static void w(String tag, String message) {
        w(tag, message, null);
    }

    public static void e(String tag, String message, Throwable e) {
        l(Level.ERROR, System.err, tag, message, e);
    }

    public static void e(String tag, String message) {
        e(tag, message, null);
    }
}
