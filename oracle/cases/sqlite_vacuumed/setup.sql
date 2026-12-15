-- VACUUM writes the ordinary tables and indexes into the new file first, then the rows of the
-- views, triggers and virtual tables, so each virtual table's row in sqlite_schema comes after its
-- shadow tables'. Two of the FTS4 tables take their columns from their content as they are made:
-- from a table named as a shadow table of theirs, and from a view.
create table posts (id integer primary key, title text not null, body text);
create virtual table posts_index using fts5(title, body, content='posts', content_rowid='id');
create virtual table words using fts5(word);
create virtual table notes using fts4(body);
create table quotes_content (said text not null, who text);
create virtual table quotes using fts4(content=quotes_content);
create virtual table boxes using rtree(id, min_x, max_x);
create virtual table shapes using geopoly(name text not null);
create view titles as select id, title from posts;
create view published as select rowid, body from posts;
create virtual table published_search using fts4(content=published);
vacuum;
