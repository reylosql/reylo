select f.id from flags f join :keys::rows(b8 bit(8) not null, b64 bit(64) not null) as k on k.b8 = f.b8 and k.b64 = f.b64
