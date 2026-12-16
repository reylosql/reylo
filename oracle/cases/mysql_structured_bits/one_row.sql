select f.id from flags f join :key::row(b1 BIT (1) not null) as k on k.b1 = f.b1
