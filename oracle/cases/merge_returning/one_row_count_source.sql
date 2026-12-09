merge into users u using (select count(*)::int as n from other) s on u.id = s.n when not matched by source then delete returning s.n
