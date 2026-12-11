import {useId, useMemo, useRef, useState, type KeyboardEvent, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Markdown, type MarkdownComponents} from '@astryxdesign/core/Markdown';
import {TextArea} from '@astryxdesign/core/TextArea';
import {TextInput} from '@astryxdesign/core/TextInput';
import {Text} from '@astryxdesign/core/Text';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import {Lock, Plus} from 'lucide-react';
import type {JamAction, JamSnapshot} from '../shared/jam';
import './jamBoard.css';

type Props = {snapshot: JamSnapshot; act: (action: JamAction) => Promise<void>};
type Channel = JamSnapshot['channels'][number];
type Member = JamSnapshot['members'][number];
type Post = JamSnapshot['posts'][number];
type Draft = {title: string; body: string};

const emptyDraft: Draft = {title: '', body: ''};
const time = new Intl.DateTimeFormat(undefined, {hour: 'numeric', minute: '2-digit'});
const fullTime = new Intl.DateTimeFormat(undefined, {dateStyle: 'medium', timeStyle: 'short'});
const markdownComponents: MarkdownComponents = {
  link: ({children}) => <>{children}</>,
  image: ({alt}) => <>{alt ? `[Image: ${alt}]` : '[Image]'}</>,
};

function Clock({at}: {at: number}) {
  const date = new Date(at);
  return at > 0 && Number.isFinite(date.getTime())
    ? <time dateTime={date.toISOString()} title={fullTime.format(date)}>{time.format(date)}</time>
    : null;
}

function age(now: number, updated: number) {
  if (updated <= 0) return '';
  const seconds = Math.max(0, Math.floor((now - updated) / 1000));
  if (seconds < 5) return 'now';
  if (seconds < 60) return `${seconds}s`;
  if (seconds < 3600) return `${Math.floor(seconds / 60)}m`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)}h`;
  return `${Math.floor(seconds / 86400)}d`;
}

function utf8Length(text: string) {
  let bytes = 0;
  for (const char of text) {
    const point = char.codePointAt(0)!;
    bytes += point < 0x80 ? 1 : point < 0x800 ? 2 : point < 0x10000 ? 3 : 4;
  }
  return bytes;
}

function sendShortcut(event: KeyboardEvent<HTMLFormElement>) {
  if (event.key === 'Enter' && (event.ctrlKey || event.metaKey) && !event.nativeEvent.isComposing) {
    event.preventDefault();
    event.currentTarget.requestSubmit();
  }
}

function ChannelSymbol({channel}: {channel: Channel}) {
  return channel.private
    ? <Icon icon={Lock} size="xsm" aria-hidden />
    : <Text type="inherit" className="jam-board-hash" aria-hidden>#</Text>;
}

function nameOf(channel: Channel) {
  return channel.name.replace(/^#/, '');
}

function Counts({unread, mentions}: {unread: number; mentions: number}) {
  return <HStack as="span" className="jam-board-counts" gap={1} align="center">
    {mentions > 0 && <Text type="inherit" className="jam-board-mention" aria-label={`${mentions} mentions`}>@{mentions}</Text>}
    {unread > 0 && <Text type="inherit" aria-label={`${unread} unread`}>{unread}</Text>}
  </HStack>;
}

const memberGroups = [
  ['error', 'Error'], ['waiting on input', 'Waiting on input'], ['working', 'Working'], ['idle', 'Idle'], ['done', 'Done'],
] as const;

function Members({members, channel, onMention}: {members: Member[]; channel?: Channel; onMention: (label: string) => void}) {
  const [expanded, setExpanded] = useState(false);
  const [selected, setSelected] = useState<string>();
  const listId = useId();
  const groups: Member[][] = memberGroups.map(() => []);
  const allowed = channel?.private && channel.memberIds ? new Set(channel.memberIds) : undefined;
  let total = 0;
  for (const member of members) {
    if (member.id === 'user' || (allowed && !allowed.has(member.id))) continue;
    const state = member.state === 'waiting' ? 'waiting on input' : member.state;
    const index = memberGroups.findIndex(([name]) => name === state);
    groups[index < 0 ? 3 : index].push(member);
    total++;
  }
  const now = Date.now();
  return <aside className="jam-board-members" aria-label="Members" data-expanded={expanded}>
    <h3 className="jam-board-rail-title jam-board-members-heading">Members <Text type="inherit">{total}</Text></h3>
    <Button className="jam-board-row jam-board-members-toggle" size="sm" variant="ghost"
      aria-expanded={expanded} aria-controls={listId} label={`${total} ${total === 1 ? 'member' : 'members'}`}
      onClick={() => setExpanded(!expanded)}>
      <HStack as="span" className="jam-board-row-content" gap={2} align="center">
        <Text type="inherit">{total} {total === 1 ? 'member' : 'members'}</Text>
        <HStack as="span" className="jam-board-member-counts" wrap="wrap">
          {!expanded && [2, 1, 0, 3, 4].map(index => groups[index].length > 0 &&
            <Text type="inherit" key={index} data-state={memberGroups[index][0]}>{groups[index].length} {index === 1 ? 'waiting' : memberGroups[index][0]}</Text>)}
        </HStack>
        <Icon icon="chevronDown" className="jam-board-disclosure-chevron" size="xsm" aria-hidden />
      </HStack>
    </Button>
    <StackItem id={listId} className="jam-board-scroll jam-board-member-list" size="fill" isScrollable aria-label="Member status">
      {!total && <p className="jam-board-empty">No agents in this channel.</p>}
      {memberGroups.map(([state, label], index) => groups[index].length > 0 && <section key={state} className="jam-board-member-group">
        <h4 data-state={state}>{label} <Text type="inherit">{groups[index].length}</Text></h4>
        {groups[index].map(member => <StackItem key={member.id}>
          <Button className="jam-board-row jam-board-member" variant="ghost" size="sm" label={`@${member.label}`}
            aria-expanded={selected === member.id} onClick={() => setSelected(selected === member.id ? undefined : member.id)}>
            <VStack as="span" className="jam-board-member-content" gap={0}>
              <HStack as="span" className="jam-board-member-line" gap={2} justify="between">
                <strong>@{member.label}</strong><Text type="inherit">{age(now, member.updated)}</Text>
              </HStack>
              {member.status && <Text type="inherit" className="jam-board-member-status">{member.status}</Text>}
            </VStack>
          </Button>
          {selected === member.id && <Button className="jam-board-mention-button" variant="secondary" size="sm" label="Mention"
            onClick={() => { setSelected(undefined); onMention(member.label); }} />}
        </StackItem>)}
      </section>)}
    </StackItem>
  </aside>;
}

function CreateChannel({snapshot, busy, cancel, create}: {
  snapshot: JamSnapshot; busy: boolean; cancel: () => void; create: (name: string, members: string[]) => void;
}) {
  const [name, setName] = useState('');
  const [members, setMembers] = useState<Set<string>>(() => new Set());
  const suffix = name.trim().replace(/^#+/, '');
  const channel = `#${suffix}`;
  const problem = !suffix ? undefined : /[#\s\u0085]/u.test(suffix) ? 'Use a name without spaces or extra # characters.'
    : snapshot.channels.some(item => item.name === channel) ? `${channel} already exists.` : undefined;
  return <form className="jam-board-form" aria-label="Create channel" aria-busy={busy}
    onSubmit={event => { event.preventDefault(); if (!busy && suffix && !problem) create(channel, [...members]); }}>
    <TextInput label="Channel name" placeholder="#channel" value={name} onChange={setName} isDisabled={busy} hasAutoFocus width="100%" />
    <fieldset className="jam-board-invites">
      <legend>Invite members to this private channel</legend>
      {snapshot.members.filter(member => member.id !== 'user').map(member =>
        <CheckboxInput key={member.id} label={`@${member.label}`} value={members.has(member.id)} isDisabled={busy}
          onChange={checked => setMembers(current => {
            const next = new Set(current);
            if (checked) next.add(member.id);
            else next.delete(member.id);
            return next;
          })} />)}
    </fieldset>
    {problem && <p className="jam-board-error">{problem}</p>}
    <HStack className="jam-board-form-actions" gap={2} wrap="wrap">
      <Button label="Cancel" size="sm" variant="ghost" isDisabled={busy} onClick={cancel} />
      <Button label="Create channel" size="sm" variant="primary" type="submit" isDisabled={!suffix || !!problem} isLoading={busy} />
    </HStack>
  </form>;
}

function Composer({draft, busy, onChange, cancel, send}: {
  draft: Draft; busy: boolean; onChange: (draft: Draft) => void; cancel: () => void; send: () => void;
}) {
  let titleLength = 0;
  for (const _ of draft.title) titleLength++;
  const bytes = utf8Length(draft.body);
  const ready = draft.title.trim() !== '' && titleLength <= 100 && bytes <= 8192 && !/[\u0085\u2028\u2029]/u.test(draft.title);
  return <form className="jam-board-form" aria-label="New post" aria-busy={busy} onKeyDown={sendShortcut}
    onSubmit={event => { event.preventDefault(); if (ready && !busy) send(); }}>
    <HStack className="jam-board-title-input" gap={2} align="center">
      <TextInput label="Post title" isLabelHidden placeholder="Title (shown when collapsed)" width="100%" hasAutoFocus
        value={draft.title} onChange={title => onChange({...draft, title})} isDisabled={busy} />
      <Text type="inherit" className={titleLength > 100 ? 'jam-board-error' : undefined}>{titleLength}/100</Text>
    </HStack>
    <TextArea label="Post body" isLabelHidden placeholder="Markdown. Use @name to mention someone." width="100%" rows={4}
      value={draft.body} onChange={body => onChange({...draft, body})} isDisabled={busy} />
    <HStack className="jam-board-form-actions" gap={2} wrap="wrap">
      <Text type="inherit" className={bytes > 8192 ? 'jam-board-error' : undefined}>{bytes} B of 8 KB</Text>
      <Button label="Cancel" size="sm" variant="ghost" isDisabled={busy} onClick={cancel} />
      <Button label="Post" tooltip="Ctrl+Enter to post" size="sm" variant="primary" type="submit" isDisabled={!ready} isLoading={busy} />
    </HStack>
  </form>;
}

function Entry({entry, children}: {entry: Post | Post['replies'][number]; children?: ReactNode}) {
  return <StackItem className="jam-board-entry">
    <HStack className="jam-board-meta" align="center" wrap="wrap"><strong>@{entry.author}</strong><Clock at={entry.created} />{children}</HStack>
    {entry.body && <Markdown headingLevelStart={4} components={markdownComponents}>{entry.body}</Markdown>}
  </StackItem>;
}

function Thread({post, open, toggle, reply, editReply, send, busy}: {
  post: Post; open: boolean; toggle: () => void;
  reply: string; editReply: (value: string) => void; send: () => void; busy: boolean;
}) {
  const id = useId();
  const input = useRef<HTMLTextAreaElement>(null);
  const bytes = open ? utf8Length(reply) : 0;
  const canReply = open && reply.trim() !== '' && bytes <= 8192;
  return <article className="jam-board-thread" data-open={open}>
    <Button className="jam-board-row jam-board-thread-toggle" label={post.title} variant="ghost" size="sm"
      aria-expanded={open} aria-controls={open ? id : undefined} aria-describedby={`${id}-meta`} data-unread={post.unread} onClick={toggle}>
      <HStack as="span" className="jam-board-row-content" gap={2} align="center">
        <Icon icon={open ? 'chevronDown' : 'chevronRight'} size="xsm" aria-hidden />
        <Text type="inherit" className="jam-board-post-title">{post.title}</Text>
        <HStack as="span" className="jam-board-meta" id={`${id}-meta`} align="center" wrap="wrap">
          {post.unread && <VisuallyHidden>Unread</VisuallyHidden>}
          {post.mentioned && <Text type="inherit" className="jam-board-mention">@you</Text>}
          <Text type="inherit">@{post.author}</Text>
          <Text type="inherit">{post.replies.length === 0 ? 'no replies' : post.replies.length === 1 ? '1 reply' : `${post.replies.length} replies`}</Text>
          <Clock at={post.replies.at(-1)?.created ?? post.created} />
        </HStack>
      </HStack>
    </Button>
    {open && <StackItem className="jam-board-thread-body" id={id}>
      <Entry entry={post}>
        <Button label="Reply" size="sm" variant="ghost" onClick={() => input.current?.focus()} />
      </Entry>
      {post.replies.map(item => <StackItem className="jam-board-reply" key={item.id}><Entry entry={item} /></StackItem>)}
      <form className="jam-board-reply-form" aria-label="Reply to post" aria-busy={busy} onKeyDown={sendShortcut}
        onSubmit={event => { event.preventDefault(); if (canReply && !busy) send(); }}>
        <TextArea ref={input} label="Reply body" isLabelHidden placeholder="Reply… Markdown, @mention" rows={2}
          width="100%" value={reply} onChange={editReply} isDisabled={busy} />
        <Button label="Reply" tooltip="Ctrl+Enter to reply" size="sm" variant="secondary" type="submit" isDisabled={!canReply} isLoading={busy} />
        {bytes > 8192 && <p className="jam-board-error">{bytes} B of 8 KB</p>}
      </form>
    </StackItem>}
  </article>;
}

function collectChannels(posts: JamSnapshot['posts']) {
  const channels = new Map<string, {posts: Post[]; unread: number; mentions: number}>();
  for (const post of posts) {
    let data = channels.get(post.channel);
    if (!data) channels.set(post.channel, data = {posts: [], unread: 0, mentions: 0});
    data.posts.push(post);
    data.unread += post.unreadCount;
    data.mentions += post.mentionCount;
  }
  return channels;
}

function readIds(post: Post) {
  return [post.id, ...post.replies.map(reply => reply.id)];
}

export function JamBoard({snapshot, act}: Props) {
  return <Board key={snapshot.root} snapshot={snapshot} act={act} />;
}

function Board({snapshot, act}: Props) {
  const [channelName, setChannelName] = useState('#main');
  const [picker, setPicker] = useState(false);
  const [unreadOnly, setUnreadOnly] = useState(false);
  const [mentionsOnly, setMentionsOnly] = useState(false);
  const [creating, setCreating] = useState(false);
  const [composing, setComposing] = useState<string>();
  const [open, setOpen] = useState<string>();
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [replies, setReplies] = useState<Record<string, string>>({});
  const inFlight = useRef(new Set<string>());
  const [pending, setPending] = useState<Set<string>>(() => new Set());
  const [error, setError] = useState<string>();
  const channelListId = useId();
  const feed = useRef<HTMLElement>(null);
  const channels = useMemo(() => collectChannels(snapshot.posts), [snapshot.posts]);
  const channel = snapshot.channels.find(item => item.name === channelName) ?? snapshot.channels[0];
  const data = channel && channels.get(channel.name);
  const unread = data?.unread ?? 0;
  const mentions = data?.mentions ?? 0;
  const draft = channel ? drafts[channel.name] ?? emptyDraft : emptyDraft;

  async function run(key: string, action: JamAction, after?: () => void) {
    if (inFlight.current.has(key)) return;
    inFlight.current.add(key);
    setPending(new Set(inFlight.current));
    setError(undefined);
    try {
      await act(action);
      after?.();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      inFlight.current.delete(key);
      setPending(new Set(inFlight.current));
    }
  }

  function choose(name: string) {
    setPicker(false);
    if (name === channel?.name) return;
    setChannelName(name);
    setComposing(undefined);
    setOpen(undefined);
    if (feed.current) feed.current.scrollTop = 0;
  }

  function toggle(post: Post) {
    if (open === post.id) { setOpen(undefined); return; }
    setOpen(post.id);
    if (post.unread) void run(`read:${post.id}`, {kind: 'read', ids: readIds(post)});
  }

  function markRead() {
    if (!channel || !data) return;
    const ids = data.posts.flatMap(post => post.unread ? readIds(post) : []);
    if (ids.length) void run(`mark:${channel.name}`, {kind: 'read', ids});
  }

  function mention(label: string) {
    if (!channel || pending.has(`post:${channel.name}`)) return;
    const name = channel.name;
    setDrafts(current => {
      const prior = current[name] ?? emptyDraft;
      return {...current, [name]: {...prior, body: `${prior.body}${prior.body && !/\s$/u.test(prior.body) ? ' ' : ''}@${label} `}};
    });
    setComposing(name);
    if (feed.current) feed.current.scrollTop = 0;
  }

  const visible = data?.posts.filter(post => (!unreadOnly || post.unread || post.id === open) && (!mentionsOnly || post.mentioned));
  return <StackItem className="jam-board" size="fill">
    <StackItem className="jam-board-layout">
      <nav className="jam-board-channels" aria-label="Channels" data-expanded={picker}>
        <HStack className="jam-board-channel-top" gap={2} align="center">
          <h3 className="jam-board-rail-title">Channels</h3>
          <Button className="jam-board-row jam-board-channel-picker" size="sm" variant="secondary"
            label={channel ? `${channel.name}${channel.private ? ' (private)' : ''}` : 'Channels'}
            aria-expanded={picker} aria-controls={channelListId} onClick={() => setPicker(!picker)}>
            <HStack as="span" className="jam-board-row-content" gap={2} align="center">
              {channel && <ChannelSymbol channel={channel} />}
              <strong className="jam-board-channel-name">{channel ? nameOf(channel) : 'Channels'}</strong>
              <Counts unread={unread} mentions={mentions} />
              <Icon icon="chevronDown" className="jam-board-disclosure-chevron" size="xsm" aria-hidden />
            </HStack>
          </Button>
          <Button label="New channel" tooltip="New channel" icon={<Icon icon={Plus} />} isIconOnly variant="ghost" size="sm"
            isDisabled={creating} onClick={() => { setPicker(false); setCreating(true); }} />
        </HStack>
        <StackItem id={channelListId} className="jam-board-scroll jam-board-channel-list" isScrollable aria-label="Channel list">
          {snapshot.channels.map(item => {
            const counts = channels.get(item.name);
            return <Button className="jam-board-row jam-board-channel" key={item.name} label={`${item.name}${item.private ? ' (private)' : ''}`}
              tooltip={item.name} size="sm" variant="ghost" aria-current={item === channel ? 'true' : undefined}
              data-unread={!!counts?.unread} onClick={() => choose(item.name)}>
              <HStack as="span" className="jam-board-row-content" gap={2} align="center">
                <ChannelSymbol channel={item} />
                <Text type="inherit" className="jam-board-channel-name">{nameOf(item)}</Text>
                <Counts unread={counts?.unread ?? 0} mentions={counts?.mentions ?? 0} />
              </HStack>
            </Button>;
          })}
        </StackItem>
      </nav>
      <section className="jam-board-center" aria-label="Channel posts">
        {channel && <header className="jam-board-channel-header">
          <h2><ChannelSymbol channel={channel} /><Text type="inherit">{nameOf(channel)}</Text>{channel.private && <small>private</small>}</h2>
          <HStack className="jam-board-filters" gap={2} align="center" wrap="wrap">
            <Button label={unread > 0 ? `Unread ${unread}` : 'Unread'} aria-pressed={unreadOnly} size="sm"
              variant={unreadOnly ? 'primary' : 'secondary'} onClick={() => setUnreadOnly(!unreadOnly)} />
            <Button label={mentions > 0 ? `Mentions me ${mentions}` : 'Mentions me'} aria-pressed={mentionsOnly} size="sm"
              variant={mentionsOnly ? 'primary' : 'secondary'} onClick={() => setMentionsOnly(!mentionsOnly)} />
            <Button label="Mark all read" size="sm" variant="ghost" isDisabled={!unread} isLoading={pending.has(`mark:${channel.name}`)} onClick={markRead} />
          </HStack>
        </header>}
        {error && <HStack className="jam-board-alert" gap={2} align="center"><p className="jam-board-error" role="alert">{error}</p>
          <Button label="Dismiss" size="sm" variant="ghost" onClick={() => setError(undefined)} />
        </HStack>}
        <StackItem ref={feed} className="jam-board-scroll jam-board-feed" size="fill" isScrollable aria-label="Threads">
          {creating && <CreateChannel snapshot={snapshot} busy={pending.has('channel')} cancel={() => setCreating(false)}
            create={(name, memberIds) => void run('channel', {kind: 'channel', name, members: memberIds}, () => { setCreating(false); choose(name); })} />}
          {channel && (composing === channel.name ? <Composer key={channel.name} draft={draft} busy={pending.has(`post:${channel.name}`)}
            onChange={next => setDrafts(current => ({...current, [channel.name]: next}))}
            cancel={() => setComposing(undefined)}
            send={() => void run(`post:${channel.name}`, {kind: 'post', channel: channel.name, ...draft}, () => {
              setDrafts(current => { const next = {...current}; delete next[channel.name]; return next; });
              setComposing(current => current === channel.name ? undefined : current);
            })} /> : <Button className="jam-board-row jam-board-compose" label={`New post in ${channel.name}…`}
            icon={<Icon icon={Plus} />} variant="secondary" size="sm" onClick={() => setComposing(channel.name)} />)}
          {!visible?.length && <p className="jam-board-empty">{!channel ? 'No channels yet.' : unreadOnly || mentionsOnly
            ? 'No matching posts. Turn off a filter to see all.'
            : `Nothing in ${channel.name} yet. Agents post here when they plan, get blocked or finish.`}</p>}
          {visible?.map(post => <Thread key={post.id} post={post} open={post.id === open} toggle={() => toggle(post)}
            reply={replies[post.id] ?? ''} editReply={body => setReplies(current => ({...current, [post.id]: body}))}
            busy={pending.has(`reply:${post.id}`)} send={() => void run(`reply:${post.id}`, {kind: 'reply', post: post.id, body: replies[post.id]}, () => {
              setReplies(current => { const next = {...current}; delete next[post.id]; return next; });
            })} />)}
        </StackItem>
      </section>
      <Members key={channel?.name} members={snapshot.members} channel={channel} onMention={mention} />
    </StackItem>
  </StackItem>;
}
