-- A user's `=` may be TRUE of a NULL.
create table links (id int primary key, owner int, code text, state text);
create unique index links_assigned on links (owner) where code is not null and state in ('open', 'active');
insert into links values (1, 1, null, 'open'), (2, 1, null, 'open');
create function same_code(text, int) returns boolean language sql immutable as $$ select coalesce($1, '0') = $2::text $$;
create operator = (leftarg = text, rightarg = int, function = same_code);
