package p2p

import (
	"fmt"
	"sync"
)

type Limits struct {
	MaxInboundConnsPerPeer           int
	MaxInboundConnsGlobal            int
	MaxOutboundConnsPerPeer          int
	MaxOutboundConnsGlobal           int
	MaxPendingInboundStreamsPerPeer  int
	MaxPendingInboundStreamsGlobal   int
	MaxPendingOutboundStreamsPerPeer int
	MaxPendingOutboundStreamsGlobal  int
	MaxInboundStreamsPerPeer         int
	MaxInboundStreamsGlobal          int
	MaxOutboundStreamsPerPeer        int
	MaxOutboundStreamsGlobal         int
}

func DefaultLimits() Limits {
	return Limits{
		MaxInboundConnsPerPeer:           32,
		MaxInboundConnsGlobal:            256,
		MaxOutboundConnsPerPeer:          32,
		MaxOutboundConnsGlobal:           256,
		MaxPendingInboundStreamsPerPeer:  16,
		MaxPendingInboundStreamsGlobal:   128,
		MaxPendingOutboundStreamsPerPeer: 16,
		MaxPendingOutboundStreamsGlobal:  128,
		MaxInboundStreamsPerPeer:         64,
		MaxInboundStreamsGlobal:          512,
		MaxOutboundStreamsPerPeer:        64,
		MaxOutboundStreamsGlobal:         512,
	}
}

type peerQuota struct {
	perPeer int
	global  int
	name    string

	mu     sync.Mutex
	total  int
	byPeer map[string]int
}

func newPeerQuota(perPeer, global int, name string) *peerQuota {
	return &peerQuota{
		perPeer: perPeer,
		global:  global,
		name:    name,
		byPeer:  make(map[string]int),
	}
}

func (q *peerQuota) tryReserve(peer string) (*quotaLease, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.byPeer[peer] >= q.perPeer {
		return nil, fmt.Errorf("peer %s limit reached", q.name)
	}
	if q.total >= q.global {
		return nil, fmt.Errorf("global %s limit reached", q.name)
	}
	q.byPeer[peer]++
	q.total++
	return &quotaLease{q: q, peer: peer, hasPeer: true, active: true}, nil
}

func (q *peerQuota) tryReserveGlobal() (*quotaLease, error) {
	q.mu.Lock()
	defer q.mu.Unlock()
	if q.total >= q.global {
		return nil, fmt.Errorf("global %s limit reached", q.name)
	}
	q.total++
	return &quotaLease{q: q, active: true}, nil
}

func (q *peerQuota) snapshot() (total, peers int) {
	q.mu.Lock()
	defer q.mu.Unlock()
	return q.total, len(q.byPeer)
}

func (q *peerQuota) peerUsed(peer string) int {
	q.mu.Lock()
	defer q.mu.Unlock()
	return q.byPeer[peer]
}

type quotaLease struct {
	q       *peerQuota
	peer    string
	hasPeer bool
	active  bool
}

func (l *quotaLease) assignPeer(peer string) error {
	if l == nil || l.q == nil {
		return nil
	}
	l.q.mu.Lock()
	defer l.q.mu.Unlock()
	if !l.active || l.hasPeer {
		return fmt.Errorf("invalid %s reservation state", l.q.name)
	}
	if l.q.byPeer[peer] >= l.q.perPeer {
		return fmt.Errorf("peer %s limit reached", l.q.name)
	}
	l.q.byPeer[peer]++
	l.peer = peer
	l.hasPeer = true
	return nil
}

func (l *quotaLease) release() {
	if l == nil || l.q == nil {
		return
	}
	l.q.mu.Lock()
	defer l.q.mu.Unlock()
	if !l.active {
		return
	}
	l.active = false
	if l.q.total > 0 {
		l.q.total--
	}
	if l.hasPeer {
		if n := l.q.byPeer[l.peer] - 1; n <= 0 {
			delete(l.q.byPeer, l.peer)
		} else {
			l.q.byPeer[l.peer] = n
		}
	}
}
