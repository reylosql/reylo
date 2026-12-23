select b.nick, b.note from orgs a left join members b on b.id = a.id where b.id is not null and a.id = 2
