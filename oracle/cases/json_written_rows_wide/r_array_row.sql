insert into r values (1, 'a', 1, 1, '{x}') returning jsonb_build_object('a', array[r]) as doc, array[r] as ar
