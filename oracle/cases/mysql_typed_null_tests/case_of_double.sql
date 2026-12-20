select p.id, p.n from posts p where second(case when p.id > 0 then cast(p.n as double) end) = 0
