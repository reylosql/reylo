create table accounts (id integer primary key, email text, team_id integer references teams(id) on delete cascade);
create table teams (id integer primary key, owner_id integer references accounts(id) on delete cascade);
create table awards (id integer primary key, prize_id integer references prizes(id), account_id integer references accounts(id));
create table prizes (id integer primary key, award_id integer references awards(id), post_id integer references posts(id));
create table posts (id integer primary key, title text, team_id integer references teams(id) on delete cascade);
create unique index accounts_email on accounts (email);
create unique index posts_title on posts (title);
