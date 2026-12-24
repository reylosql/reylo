select b.nick, b.note from orgs a left join members b on b.id = a.id where isnull(b.kind, 'x') = 'x' and a.id = 3
