select v.x, l.o from (values (1)) v (x) cross join lateral (select json_build_object('s', sum(w.y)) as o from (values (2)) w (y) where w.y > v.x + 5) l
