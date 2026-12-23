select b.nick, b.note from orgs a left join members b on b.id = a.id and b.id = 1 where b.kind = 'x' or a.id = 3
