update tokens set kind = 'user', user_id = :user_id where kind = 'service' returning name, user_id
