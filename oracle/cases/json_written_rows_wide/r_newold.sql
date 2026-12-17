insert into r values (1, 'a', 1, 1, '{x}') returning jsonb_build_object('n', new.tag, 'nr', to_jsonb(new)) as doc
