select json_arrayagg(nick order by id) as present, json_arrayagg(nick order by id null on null) as all_names from users
