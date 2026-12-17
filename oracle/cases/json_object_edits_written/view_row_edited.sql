insert into kept (id, tag, qty) values (100001, 't', null) returning to_jsonb(kept) - 'tag' as doc
