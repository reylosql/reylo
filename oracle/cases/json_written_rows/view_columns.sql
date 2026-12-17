update kept set qty = null where id > 0 returning jsonb_build_object('qty', qty, 'tag', tag) as doc
