-- One user, by id.
select id, email, name, bio, role, created_at from users where id = :id
