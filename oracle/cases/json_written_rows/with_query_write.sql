with w as (insert into kept (id, tag, qty) values (100004, 't', null) returning *) select jsonb_build_object('qty', w.qty, 'tag', w.tag) as doc, to_jsonb(w) as row from w
