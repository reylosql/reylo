-- One user, by id.
select id, name, email, role, created_at from users where id = :id
