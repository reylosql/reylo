select p.id, l.person from people p join logins l using (email) where lower(email) = :email
