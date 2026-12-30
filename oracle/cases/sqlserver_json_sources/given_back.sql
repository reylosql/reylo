-- Functions that give one of their arguments back, over a document's column, and those that make new text of it.
select (select greatest(d.doc, N'') as most, least(d.doc, N'~') as fewest, choose(1, d.part, N'') as picked, choose(2, N'', d.doc) as picked_text, trim(d.doc) as trimmed, replace(d.doc, N'~', N'') as replaced, d.doc + N'' as joined
  from (select e.id, (select e.id as id, e.region as region for json path) as doc, json_query(cast(e.payload as nvarchar(200)), '$.tags') as part from events e) d for json path) as docs
