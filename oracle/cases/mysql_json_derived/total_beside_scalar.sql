select d.n, d.doc from (select count(*) as n, (select json_object('id', p.id)) as doc from posts p where p.id = 42) d
