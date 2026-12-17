with flaky as (select * from flaky) select /*+ merge(d) */ d.m from (select u.id, (select f.v from flaky f where f.id = u.id) as m from users u) d where d.m is not null
