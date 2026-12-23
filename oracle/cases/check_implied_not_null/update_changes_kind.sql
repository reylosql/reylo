update tokens set kind = 'user', user_id = 7 where kind = 'service' returning name, user_id
