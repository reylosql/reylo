-- A frame that always holds the current row (no frame clause, or one that starts at or before
-- the current row and ends at or after it, excluding neither it nor its group) guarantees an
-- input unless a FILTER removes it. Then `min` and `max` follow a non-null argument, and so do
-- `sum` and `avg` of exact integers such as posts.id, a rowid alias. A loose column may hold
-- both 1e999 and -1e999, whose sum is NaN, which SQLite returns as NULL.
-- A window's `group_concat` and `string_agg` stay nullable:
-- before 3.47.0 (libSQL and Turso run 3.45.1) they are NULL over a frame of nothing but ''. The
-- ordering columns hold NULL, the infinities, text and blobs, which a RANGE offset meets.
create table users (id integer primary key, name text not null);
create table posts (id integer primary key, user_id integer not null references users (id), title text not null, published_at text, score real, rank, note text);
insert into users (name) values ('Ada'), ('Grace');
insert into posts (user_id, title, published_at, score, rank, note) values (1, 'Hello', '2026-01-01T00:00:00.000Z', 1.5, 2, 'n'), (1, 'Draft', null, null, null, null), (2, 'Notes', '2026-02-03T00:00:00.000Z', 1e999, 'x', null);
