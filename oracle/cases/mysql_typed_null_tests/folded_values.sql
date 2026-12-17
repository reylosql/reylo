select s.id, s.v from (select id, (values row(cast(n as double))) as v from posts) s where second(s.v) is not null
