with s as (select id, if(id > 0, cast(n as double), 0) as score from posts) select max(s.score) as top from s where minute(s.score) = 0 group by s.id
