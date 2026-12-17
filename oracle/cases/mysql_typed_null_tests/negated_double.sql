select p.id, p.n from posts p where second(-cast(p.n as double)) is not null
