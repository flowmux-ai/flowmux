// SPDX-License-Identifier: GPL-3.0-or-later
// Run with MallocStackLogging=lite on a logged-in macOS desktop.
#include <gtk/gtk.h>
#include <string.h>
#include <unistd.h>

static void
drain_for (gint64 milliseconds)
{
  gint64 end = g_get_monotonic_time () + milliseconds * 1000;
  while (g_get_monotonic_time () < end)
    {
      g_main_context_iteration (NULL, FALSE);
      g_usleep (1000);
    }
}

int
main (void)
{
  gtk_init ();
  GtkWindow *main_window = GTK_WINDOW (gtk_window_new ());
  gtk_window_present (main_window);
  drain_for (500);

  for (int i = 0; i < 15; i++)
    {
      GtkWindow *window = GTK_WINDOW (gtk_window_new ());
      gtk_window_set_default_size (window, 1280, 800);
      gtk_window_set_child (window, gtk_label_new ("GTK lifetime test"));
      gtk_window_present (window);
      drain_for (200);
      g_assert_true (gtk_widget_get_mapped (GTK_WIDGET (window)));
      GtkNative *native = GTK_NATIVE (window);
      if (i == 0)
        g_print ("Renderer %s\n", G_OBJECT_TYPE_NAME (gtk_native_get_renderer (native)));
      cairo_rectangle_int_t rect = { 0, 0, 800, 600 };
      cairo_region_t *region = cairo_region_create_rectangle (&rect);
      gdk_surface_set_input_region (gtk_native_get_surface (native), region);
      cairo_region_destroy (region);
      gtk_window_destroy (window);
      drain_for (60);
    }
  drain_for (3000);

  // Inspect while the main window is still live. Ignore unrelated system leaks.
  g_autofree char *pid = g_strdup_printf ("%d", getpid ());
  char *args[] = { "/usr/bin/leaks", "-quiet", pid, NULL };
  g_autofree char *output = NULL;
  int status;
  gboolean ran = g_spawn_sync (NULL, args, NULL, 0, NULL, NULL, &output, NULL, &status, NULL);
  gtk_window_destroy (main_window);
  if (!ran || !strstr (output, "leaks for "))
    return 2;
  g_print ("%s", output);
  if (g_spawn_check_wait_status (status, NULL))
    return 0;
  if (!strstr (output, "STACK OF "))
    return 2;
  return strstr (output, "-[GdkMacosLayer layoutSublayers]") ||
         strstr (output, "-[GdkMacosLayer setOpaqueRegion:]") ||
         strstr (output, "-[GdkMacosBaseView initWithFrame:]") ||
         strstr (output, "-[GdkMacosBaseView setInputArea:]");
}
