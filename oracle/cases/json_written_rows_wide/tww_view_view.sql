insert into tww values (100007, 'a', null, 1, '{x}') returning jsonb_build_object('qty', qty, 'q', qty + 0) as doc
