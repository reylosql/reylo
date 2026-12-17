select u.id, v.user_id, v.day from users u left join dated v on v.user_id = u.id where extract(year from v.day) = 2020
