declare @msg nvarchar(100) = N'set ansi_defaults off';
set @msg = N'set ansi_warnings off';
select total * 2 as doubled, @msg as msg from orders
