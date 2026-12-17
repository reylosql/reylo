select s.id, s.v from (select id, (select cast(n as double)) as v from posts) s where second(s.v) is not null
