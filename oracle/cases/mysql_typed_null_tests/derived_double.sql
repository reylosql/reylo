select s.id, s.score from (select id, cast(n as double) as score from posts) s where second(s.score) is not null
