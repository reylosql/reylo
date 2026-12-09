select coalesce(j->>'name', a) as n from docs where coalesce(j->>'name', 'x') = 'x'
