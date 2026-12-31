select u.id, coalesce(u.prefs, json_object()) as prefs, coalesce(d.prefs, json_object()) as same from users u join (select id, prefs from users) d on d.id = u.id
