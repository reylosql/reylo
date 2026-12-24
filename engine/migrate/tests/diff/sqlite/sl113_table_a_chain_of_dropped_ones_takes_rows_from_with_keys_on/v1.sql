create table users (id integer primary key, email text);
create table teams (id integer primary key, owner_id integer references users(id) on delete cascade);
create table channels (id integer primary key, team_id integer references teams(id) on delete cascade);
create table posts (id integer primary key, body text, user_id integer references users(id), channel_id integer references channels(id) on delete cascade);
