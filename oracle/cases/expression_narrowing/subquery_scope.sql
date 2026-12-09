select (select j->>'name' from docs d2 where d2.id = d.id + 1) as n from docs d where j->>'name' is not null
