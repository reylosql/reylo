select m.nick from orgs o left join members2 m on m.id = o.id + 100 where m.kind <> all (array[]::text[])
