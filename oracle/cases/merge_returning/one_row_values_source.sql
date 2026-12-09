merge into users u using (values (5, 'x'::text)) s (id, label) on u.id = s.id when not matched by source then delete returning s.id, s.label
