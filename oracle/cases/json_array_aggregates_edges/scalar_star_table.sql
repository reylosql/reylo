select jsonb_build_object('v', (select s.* from solo s where s.v = 3)) as doc
