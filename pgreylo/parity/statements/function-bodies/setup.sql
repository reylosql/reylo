-- The statements of oracle/cases/function_bodies that read a SQL function's body, over tables of their own: a call
-- the engine reads through the body is where the server's answer carries `notes` and `tables`.
drop table if exists fbp_comments cascade;
drop table if exists fbp_posts cascade;
create table fbp_posts (id bigint primary key, title text not null, author_id bigint not null, archived boolean not null default false, done boolean not null default false);
create table fbp_comments (id bigint primary key, post_id bigint not null references fbp_posts, body text not null, note text);

create or replace function fbp_comments_for(p bigint) returns table (id bigint, body text) language sql stable as $$ select id, body from fbp_comments where post_id = p $$;
create or replace function fbp_one_comment(x bigint) returns table (id bigint, body text) language sql stable as $$ select id, body from fbp_comments where id = x $$;
create or replace function fbp_the_default_volatility(p bigint) returns table (id bigint, body text) language sql as $$ select id, body from fbp_comments where post_id = p $$;
create or replace function fbp_atomic_key(x bigint) returns table (id bigint, body text) language sql stable begin atomic select c.id, c.body from fbp_comments c where c.id = x; end;
create or replace function fbp_first_of_post(p bigint) returns fbp_comments language sql stable as $$ select * from fbp_comments where post_id = p $$;
create or replace function fbp_count_of(p bigint) returns bigint language sql stable as $$ select count(*) from fbp_comments where post_id = p $$;
create or replace function fbp_is_open(t fbp_posts) returns boolean language sql stable as $$ select not t.archived and not t.done $$;
create or replace function fbp_comments_json(p bigint) returns jsonb language sql stable as $$ select coalesce(jsonb_agg(c), '[]'::jsonb) from (select id, body from fbp_comments where post_id = p) c $$;
create or replace function fbp_chain_3(p bigint) returns table (id bigint) language sql stable as $$ select id from fbp_comments where post_id = p $$;
create or replace function fbp_chain_2(p bigint) returns table (id bigint) language sql stable as $$ select id from fbp_chain_3(p) $$;
create or replace function fbp_chain_1(p bigint) returns table (id bigint) language sql stable as $$ select id from fbp_chain_2(p) $$;
create or replace function fbp_plpgsql(p bigint) returns table (id bigint, body text) language plpgsql stable as $$ begin return query select c.id, c.body from fbp_comments c where c.post_id = p; end $$;
