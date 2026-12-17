select p.id, p.n from posts p where extract(minute from cast(p.n as real)) = 0
