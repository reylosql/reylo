select p.id, l.person from logins l join people p using (email) where lower(email) = :email
