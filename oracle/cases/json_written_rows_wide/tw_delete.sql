delete from tw where id > 0 returning jsonb_build_object('qty', qty, 'q', qty + 0) as doc
