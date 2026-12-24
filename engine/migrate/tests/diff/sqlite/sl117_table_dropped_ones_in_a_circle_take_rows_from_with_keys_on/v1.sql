create table accounts (id integer primary key, email text, team_id integer references teams(id) on delete cascade);
create table teams (id integer primary key, owner_id integer references accounts(id) on delete cascade, lead_id integer references badges(id));
create table badges (id integer primary key, team_id integer references teams(id) on delete set null, account_id integer references accounts(id));
create table awards (id integer primary key, badge_id integer references badges(id), prize_id integer references prizes(id));
create table prizes (id integer primary key, award_id integer references awards(id), account_id integer references accounts(id));
create table posts (id integer primary key, title text, team_id integer references teams(id) on delete cascade);
create unique index accounts_email on accounts (email);
