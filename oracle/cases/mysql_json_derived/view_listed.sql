select json_arrayagg(doc) as docs, json_arrayagg(prefs) as prefs from profiles
