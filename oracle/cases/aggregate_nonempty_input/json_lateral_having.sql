select v.x, l.o from (values (1)) v (x) left join lateral (select json_build_object('s', sum(w.y)) as o from (values (2)) w (y) having count(*) > 5) l on true
