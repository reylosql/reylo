select k.id from (select 2, 1::integer) p(tag) join bigkeys k on p.int4 = k.id
