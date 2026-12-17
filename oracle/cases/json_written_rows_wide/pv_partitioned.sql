insert into pv values (100009, null, 'a') returning jsonb_build_object('qty', qty, 'tag', tag) as doc
