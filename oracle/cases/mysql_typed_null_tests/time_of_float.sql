select p.id, p.n from posts p where cast(convert(p.n, float) as time) is not null
