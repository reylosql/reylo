merge into users u using (select 5 as id, 'x'::text as label) s on u.id = s.id when matched then update set name = s.label when not matched by source then delete returning s.id, s.label
