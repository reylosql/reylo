insert into kept (id, tag, qty) values (100003, 't', null) returning to_jsonb(kept) as doc, (select to_jsonb(b) from base_t b where b.id = 1) as unrelated
