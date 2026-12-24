select a.id, max(b.note) as note, min(b.nick) as nick from orgs a left join members b on b.id = a.id where a.id = 3 group by a.id
