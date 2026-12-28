package cubel;

import java.io.File;
import java.lang.instrument.Instrumentation;
import java.lang.management.GarbageCollectorMXBean;
import java.lang.management.ManagementFactory;
import java.lang.management.MemoryUsage;
import java.lang.reflect.Array;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.ArrayDeque;
import java.util.Collections;
import java.util.HashMap;
import java.util.IdentityHashMap;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.atomic.AtomicReference;
import javax.management.NotificationEmitter;

/**
 * Tells the panel how the game is doing from inside, writing it in a file.
 *
 * It changes nothing of the game nor knows its names, which are different in
 * each version: all of them keep how long the last hundred ticks took in a
 * list of a hundred numbers, near the thread "Server thread".
 */
public final class Agent implements Runnable {
    private static final int TICKS = 100;
    private static final int ROUNDS = 5;

    private final Path file;
    private long[] ticks;
    private long[] before;
    private int searches;

    private long collections;
    private long collecting;
    private long longest;

    private Agent(Path file) {
        this.file = file;
    }

    public static void premain(String folder, Instrumentation own) {
        try {
            open(own);
        } catch (Throwable ignored) {
            // Then there are no ticks, but there is the rest.
        }
        Thread thread = new Thread(new Agent(new File(folder, "live.json").toPath()), "Cubel");
        thread.setDaemon(true);
        thread.start();
    }

    /** From Java 9, who wants to look into java.lang has to say so. */
    private static void open(Instrumentation own) throws Exception {
        Method moduleOf;
        try {
            moduleOf = Class.class.getMethod("getModule");
        } catch (NoSuchMethodException old) {
            return;
        }
        Class<?> module = Class.forName("java.lang.Module");
        Object base = moduleOf.invoke(Thread.class);
        Set<?> self = Collections.singleton(moduleOf.invoke(Agent.class));
        Method redefine = Instrumentation.class.getMethod(
                "redefineModule", module, Set.class, Map.class, Map.class, Set.class, Map.class);
        redefine.invoke(own, base, Collections.emptySet(), Collections.emptyMap(),
                Collections.singletonMap("java.lang", self), Collections.emptySet(), Collections.emptyMap());
    }

    @Override
    public void run() {
        try {
            listen();
        } catch (Throwable ignored) {
            // Without this module of Java there are no pauses.
        }
        long since = System.nanoTime();
        int round = 0;
        int count = 0;
        long spent = 0;
        long worst = 0;
        while (true) {
            try {
                Thread.sleep(1000);
                if (ticks == null) {
                    // Finding it costs: less and less often.
                    searches++;
                    if (searches < 60 || searches % 30 == 0) {
                        search();
                    }
                    if (ticks != null) {
                        // What it takes to start says nothing of how it goes.
                        since = System.nanoTime();
                        round = 0;
                        continue;
                    }
                } else {
                    long[] now = ticks.clone();
                    for (int at = 0; at < TICKS; at++) {
                        if (now[at] != before[at]) {
                            count++;
                            spent += now[at];
                            worst = Math.max(worst, now[at]);
                        }
                    }
                    before = now;
                }
                if (++round < ROUNDS) {
                    continue;
                }
                long end = System.nanoTime();
                double seconds = (end - since) / 1e9;
                write(count / seconds, count == 0 ? 0 : spent / 1e6 / count, worst / 1e6);
                since = end;
                round = 0;
                count = 0;
                spent = 0;
                worst = 0;
            } catch (InterruptedException ended) {
                return;
            } catch (Throwable ignored) {
                // The game matters more than this.
                round = 0;
            }
        }
    }

    private void write(double tps, double mean, double worst) throws Exception {
        MemoryUsage heap = ManagementFactory.getMemoryMXBean().getHeapMemoryUsage();
        long count;
        long total;
        long most;
        synchronized (this) {
            count = collections;
            total = collecting;
            most = longest;
            collections = 0;
            collecting = 0;
            longest = 0;
        }
        String json = String.format(Locale.ROOT,
                "{\"at\":%d,\"ticks\":%b,\"tps\":%.2f,\"mspt\":%.2f,\"worst\":%.2f,\"heap\":%d,\"heapMost\":%d,"
                        + "\"classes\":%d,\"threads\":%d,\"gcCount\":%d,\"gcTotal\":%d,\"gcMost\":%d}",
                System.currentTimeMillis(), ticks != null, tps, mean, worst, heap.getUsed(), heap.getMax(),
                ManagementFactory.getClassLoadingMXBean().getLoadedClassCount(),
                ManagementFactory.getThreadMXBean().getThreadCount(), count, total, most);
        Path half = file.resolveSibling("live.new");
        Files.write(half, json.getBytes(StandardCharsets.UTF_8));
        Files.move(half, file, StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
    }

    private void listen() {
        for (GarbageCollectorMXBean bean : ManagementFactory.getGarbageCollectorMXBeans()) {
            String name = bean.getName();
            // These work while the game goes on.
            if (name.contains("Concurrent") || name.contains("Cycles") || !(bean instanceof NotificationEmitter)) {
                continue;
            }
            ((NotificationEmitter) bean).addNotificationListener((news, hand) -> {
                Object data = news.getUserData();
                if (data instanceof javax.management.openmbean.CompositeData) {
                    Object info = ((javax.management.openmbean.CompositeData) data).get("gcInfo");
                    long took = (Long) ((javax.management.openmbean.CompositeData) info).get("duration");
                    synchronized (Agent.this) {
                        collections++;
                        collecting += took;
                        longest = Math.max(longest, took);
                    }
                }
            }, null, null);
        }
    }

    private void search() throws Exception {
        for (Thread thread : Thread.getAllStackTraces().keySet()) {
            if ("Server thread".equals(thread.getName())) {
                Object start = field(thread, Thread.class, "target");
                Object holder = field(thread, Thread.class, "holder");
                if (holder != null) {
                    start = field(holder, holder.getClass(), "task");
                }
                // In some, the thread itself is the one that has it.
                long[] found = start == null ? walk(thread) : walk(start);
                if (found != null) {
                    before = found.clone();
                    ticks = found;
                }
                return;
            }
        }
    }

    private static Object field(Object of, Class<?> kind, String name) {
        try {
            Field field = kind.getDeclaredField(name);
            field.setAccessible(true);
            return field.get(of);
        } catch (Throwable missing) {
            return null;
        }
    }

    /** Look at what is near, from the nearest. */
    private static long[] walk(Object start) {
        Map<Object, Integer> seen = new IdentityHashMap<>();
        Map<Class<?>, Field[]> known = new HashMap<>();
        ArrayDeque<Object> waiting = new ArrayDeque<>();
        waiting.add(start);
        seen.put(start, 0);
        while (!waiting.isEmpty() && seen.size() < 5000) {
            Object one = waiting.poll();
            int depth = seen.get(one);
            if (one instanceof AtomicReference) {
                add(((AtomicReference<?>) one).get(), depth, seen, waiting);
                continue;
            }
            for (Class<?> kind = one.getClass(); kind != null && kind != Object.class; kind = kind.getSuperclass()) {
                if (kind.getName().startsWith("java.") || kind.isArray()) {
                    break;
                }
                Field[] fields = known.get(kind);
                if (fields == null) {
                    try {
                        fields = kind.getDeclaredFields();
                    } catch (Throwable missing) {
                        fields = new Field[0];
                    }
                    known.put(kind, fields);
                }
                for (Field field : fields) {
                    Class<?> type = field.getType();
                    if (Modifier.isStatic(field.getModifiers()) || (type.isPrimitive())) {
                        continue;
                    }
                    Object value;
                    try {
                        field.setAccessible(true);
                        value = field.get(one);
                    } catch (Throwable closed) {
                        continue;
                    }
                    if (type == long[].class && value != null && Array.getLength(value) == TICKS) {
                        return (long[]) value;
                    }
                    add(value, depth, seen, waiting);
                }
            }
        }
        return null;
    }

    private static void add(Object value, int depth, Map<Object, Integer> seen, ArrayDeque<Object> waiting) {
        if (value == null || depth >= 4 || seen.containsKey(value)) {
            return;
        }
        if (value instanceof AtomicReference || !value.getClass().getName().startsWith("java.")) {
            seen.put(value, depth + 1);
            waiting.add(value);
        }
    }
}
