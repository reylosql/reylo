select upper(b.note) as shout, b.nick + N'!' as hey from orgs a left join members b on b.id = a.id where a.id = 3
