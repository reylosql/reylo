select f.id from flags f join :keys::rows(on_off boolean not null) as k on k.on_off = f.on_off
