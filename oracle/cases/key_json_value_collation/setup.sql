-- An index's expression part of a domain's type, under a nondeterministic collation, is no key
-- where the index compares under another: JSON_VALUE's RETURNING converts to the domain with no
-- dependency on it, so the part's own type is what says so. 'a' and 'A' are unique under "C",
-- and equal under ci.
create collation ci (provider = icu, locale = 'und-u-ks-level2', deterministic = false);
create domain ci_text as text collate ci;
create table t (id int primary key, doc jsonb);
create unique index t_e on t ((json_value(doc, '$.e' returning ci_text)) collate "C");
insert into t values (1, '{"e":"a"}'), (2, '{"e":"A"}');
-- The same type under a function that returns text, which takes the collation of its argument.
create function collated_text(value anyelement) returns text language sql immutable as $$ select value::text $$;
create unique index t_wrapped on t ((collated_text(json_value(doc, '$.e' returning ci_text))) collate "C");
