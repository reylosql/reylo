-- A document read through a view and cast to a type no document has is its text, where the cast stands in the document.
select (select cast(d.doc as nvarchar(200)) as short, cast(d.doc as varchar(max)) as narrow, cast(d.doc as nvarchar(max)) as whole, left(d.doc, 20) as start from documents d for json path) as docs
