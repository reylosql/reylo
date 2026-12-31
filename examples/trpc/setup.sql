create table users (
  id serial primary key,
  name text not null
);
create table tasks (
  id serial primary key,
  title text not null,
  assignee_id int references users(id)
);
insert into users (name) values ('Ada'), ('Sam');
insert into tasks (title, assignee_id) values
  ('Book the room', 1),
  ('Order lunch', null),
  ('Send invitations', 2),
  ('Test the projector', null);
