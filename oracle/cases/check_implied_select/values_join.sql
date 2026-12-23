select t.name from (values ('service')) v(k) join tokens t on t.kind = v.k
