select s.v, jsonb_build_object('v', (select s.*)) as doc from solo s
