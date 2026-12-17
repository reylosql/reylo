delete from kept where id = 1 returning to_jsonb(kept) as doc
