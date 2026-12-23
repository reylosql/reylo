select e.id, k.day from events e join :keys::rows(day date not null, uid uuid) as k on k.day = e.day
