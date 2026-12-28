-- Same shop as the design canvas. Rebuilt from scratch on every seed.
set nocount on; set xact_abort on;
if db_id('Billing') is null create database Billing;
GO
use Billing;
set nocount on; set xact_abort on;
drop table if exists dbo.shipments, dbo.refunds, dbo.order_items, dbo.orders, dbo.products, dbo.customers;
create table dbo.customers (id bigint primary key, name nvarchar(100) not null, city nvarchar(60) not null, joined date not null);
create table dbo.products (id bigint primary key, name nvarchar(100) not null, price decimal(10,2) not null);
create table dbo.orders (id bigint primary key, customer_id bigint not null references dbo.customers, status nvarchar(20) not null, total decimal(10,2) not null default 0, placed_at datetime2 not null);
create table dbo.order_items (order_id bigint not null references dbo.orders, line int not null, product_id bigint not null references dbo.products, quantity int not null, primary key (order_id, line));
create table dbo.refunds (id bigint primary key, order_id bigint not null references dbo.orders, reason nvarchar(60) not null);
insert dbo.customers select value, choose(1+value%8,N'Mai',N'Jonas',N'Ines',N'Theo',N'Linnéa',N'Omar',N'Sofia',N'Kenji')+N' '+choose(1+value%7,N'Trần',N'Weber',N'Duarte',N'Laurent',N'Berg',N'Haddad',N'Rossi'), choose(1+value%5,N'Hà Nội',N'Berlin',N'Lisbon',N'Lyon',N'Oslo'), dateadd(day,value%2000,'2021-01-01') from generate_series(1,48000);
insert dbo.products select value, choose(1+value%5,N'Da Lat honey process',N'Ceramic dripper',N'Kenya AA',N'Gift box',N'Filter papers')+N' '+cast(value as nvarchar(10)), 5+(value*37%4500)/100.0 from generate_series(1,1200);
insert dbo.orders select value, 1+(cast(value as bigint)*7919)%48000, choose(1+value%6,'paid','packed','shipped','shipped','shipped','refunded'), 0, dateadd(minute,value-212000,sysutcdatetime()) from generate_series(1,212000);
insert dbo.order_items select o.value, l.value, 1+(o.value*31+l.value*17)%1200, 1+(o.value+l.value)%3 from generate_series(1,212000) o join generate_series(1,4) l on l.value<=1+o.value%4;
update o set total=t.total from dbo.orders o join (select order_id, sum(quantity*price) total from dbo.order_items join dbo.products p on p.id=product_id group by order_id) t on t.order_id=o.id;
insert dbo.refunds select top 3100 row_number() over (order by id), id, choose(1+id%3,'Damaged','Late','Changed mind') from dbo.orders where status='refunded' order by id;
create index ix_orders_customer on dbo.orders(customer_id); create index ix_orders_placed on dbo.orders(placed_at); create index ix_items_product on dbo.order_items(product_id);
-- For Doctor to find: a foreign key without an index (shipments.order_id), an index nobody reads and one that exists twice.
create table dbo.shipments (id bigint primary key, order_id bigint not null references dbo.orders, carrier nvarchar(20) not null, tracking char(32) not null, shipped_at datetime2 not null);
insert dbo.shipments select value, value, choose(1+value%3,N'DHL',N'GHN',N'PostNord'), convert(char(32), hashbytes('MD5', cast(value as varchar(12))), 2), dateadd(minute,value-212000,sysutcdatetime()) from generate_series(1,150000);
create index ix_shipments_tracking on dbo.shipments(tracking); create index ix_orders_by_customer on dbo.orders(customer_id);
GO
-- Doctor reads slow queries from Query Store. Every query counts here, not only the ones SQL Server finds worth keeping.
alter database Billing set query_store = on (operation_mode = read_write, query_capture_mode = all);
GO
