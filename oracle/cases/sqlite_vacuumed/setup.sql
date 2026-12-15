-- VACUUM copies the ordinary tables and indexes into the new file first, then the rows of the
-- views, triggers and virtual tables, so each virtual table's row in sqlite_schema comes after its
-- shadow tables'. Every virtual table here is read and written after the file is VACUUMed, among
-- them one that takes its columns from a content table as it is made.
create table posts (id integer primary key, title text not null, body text);
create virtual table posts_index using fts5(title, body, content='posts', content_rowid='id');
create virtual table words using fts5(word);
create virtual table notes using fts4(body);
create table quotes_content (said text not null, who text);
create virtual table quotes using fts4(content=quotes_content);
create virtual table boxes using rtree(id, min_x, max_x);
create virtual table shapes using geopoly(name text not null);
create view titles as select id, title from posts;
vacuum;
